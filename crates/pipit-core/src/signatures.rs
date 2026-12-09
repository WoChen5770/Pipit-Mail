use crate::i18n;
use crate::{database::Database, CoreError, Result};
use mail_parser::decoders::html::html_to_text;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct AccountSignature {
    pub id: String,
    pub account_id: String,
    pub html: String,
}

pub fn list_dedicated(database: &Database) -> Result<Vec<AccountSignature>> {
    database.with_connection(|db| effective_dedicated(db, None))
}

fn effective_dedicated(db: &Connection, account_id: Option<&str>) -> Result<Vec<AccountSignature>> {
    let mut statement = db.prepare(
        "SELECT id,account_id,html FROM signatures
         WHERE (is_default_new OR is_default_reply) AND (?1 IS NULL OR account_id=?1)
         ORDER BY account_id,is_default_new DESC,name COLLATE NOCASE,id",
    )?;
    let rows = statement.query_map([account_id], |row| {
        Ok(AccountSignature {
            id: row.get(0)?,
            account_id: row.get(1)?,
            html: row.get(2)?,
        })
    })?;
    let mut effective: Vec<AccountSignature> = Vec::new();
    for row in rows {
        let mut signature = row?;
        if effective
            .last()
            .is_some_and(|previous| previous.account_id == signature.account_id)
        {
            continue;
        }
        normalize_html(&mut signature.html);
        if !signature.html.is_empty() {
            effective.push(signature);
        }
    }
    Ok(effective)
}

pub fn save_dedicated(
    database: &Database,
    account_id: &str,
    mut html: String,
) -> Result<Option<AccountSignature>> {
    validate_html(&mut html)?;
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let signature = if html.is_empty() {
            None
        } else {
            let id = effective_dedicated(&transaction, Some(account_id))?
                .pop()
                .map_or_else(|| Uuid::new_v4().to_string(), |previous| previous.id);
            Some(AccountSignature { id, account_id: account_id.into(), html })
        };
        transaction.execute(
            "UPDATE signatures SET is_default_new=0,is_default_reply=0
             WHERE account_id=?1 AND (is_default_new OR is_default_reply)",
            [account_id],
        )?;
        if let Some(signature) = &signature {
            transaction.execute(
                "INSERT INTO signatures(id,account_id,name,html,is_default_new,is_default_reply)
                 VALUES (?1,?2,'专用签名',?3,1,1)
                 ON CONFLICT(id) DO UPDATE SET html=excluded.html,is_default_new=1,is_default_reply=1",
                params![signature.id, account_id, signature.html],
            )?;
        }
        transaction.commit()?;
        Ok(signature)
    })
}

fn validate_html(html: &mut String) -> Result<()> {
    if html.len() > 100_000 {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "签名正文最多 100 KB",
                "The signature body can be up to 100 KB",
            )
            .into(),
        ));
    }
    normalize_html(html);
    Ok(())
}

fn normalize_html(html: &mut String) {
    if !html_to_text(html).chars().any(|character| {
        !character.is_whitespace() && !matches!(character, '\u{200b}' | '\u{feff}')
    }) && dom_query::Document::from(html.as_str())
        .select("img[src], hr")
        .nodes()
        .is_empty()
    {
        html.clear();
    }
}

pub fn global(database: &Database) -> Result<String> {
    database.with_connection(|db| {
        Ok(db
            .query_row("SELECT html FROM global_signature WHERE id=1", [], |row| {
                row.get(0)
            })
            .optional()?
            .unwrap_or_default())
    })
}

pub fn save_global(database: &Database, mut html: String) -> Result<String> {
    validate_html(&mut html)?;
    database.with_connection(|db| {
        if html.is_empty() {
            db.execute("DELETE FROM global_signature WHERE id=1", [])?;
        } else {
            db.execute(
                "INSERT INTO global_signature(id,html) VALUES (1,?1) ON CONFLICT(id) DO UPDATE SET html=excluded.html",
                [&html],
            )?;
        }
        Ok(())
    })?;
    Ok(html)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_blank_content_clears_the_signature() {
        let database = Database::open(":memory:").unwrap();
        assert_eq!(
            save_global(&database, "<p>Global signature</p>".into()).unwrap(),
            "<p>Global signature</p>"
        );
        assert_eq!(global(&database).unwrap(), "<p>Global signature</p>");
        assert_eq!(
            save_global(&database, "<p> &nbsp; <br>\u{200b}</p>".into()).unwrap(),
            ""
        );
        assert_eq!(global(&database).unwrap(), "");
        assert_eq!(save_global(&database, "<hr>".into()).unwrap(), "<hr>");
    }
}
