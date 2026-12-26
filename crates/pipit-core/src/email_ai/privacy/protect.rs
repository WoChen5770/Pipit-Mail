use super::{codec, detect, PrivacyCategory, Settings};
use crate::{database::Database, i18n, CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{BTreeMap, BTreeSet};
use zeroize::Zeroize;

pub(in crate::email_ai) type TokenMap = BTreeMap<String, String>;

pub(in crate::email_ai) struct Context<'a> {
    pub settings: Settings,
    secret: [u8; 32],
    database: Option<&'a Database>,
    pub tokens: TokenMap,
    sent: BTreeSet<String>,
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

impl<'a> Context<'a> {
    pub fn ephemeral(settings: Settings) -> Self {
        Self {
            settings,
            secret: rand::random(),
            database: None,
            tokens: TokenMap::new(),
            sent: BTreeSet::new(),
        }
    }

    pub fn persistent(settings: Settings, database: &'a Database) -> Result<Self> {
        let secret = if settings.enabled {
            database.with_connection(|db| {
                let proposed: [u8; 32] = rand::random();
                db.execute(
                    "INSERT OR IGNORE INTO email_ai_privacy_secret(id,secret) VALUES(1,?1)",
                    [proposed.as_slice()],
                )?;
                let bytes: Vec<u8> = db.query_row(
                    "SELECT secret FROM email_ai_privacy_secret WHERE id=1",
                    [],
                    |row| row.get(0),
                )?;
                bytes.try_into().map_err(|_| privacy_error())
            })?
        } else {
            [0; 32]
        };
        Ok(Self {
            settings,
            secret,
            database: Some(database),
            tokens: TokenMap::new(),
            sent: BTreeSet::new(),
        })
    }

    pub fn token(
        &mut self,
        category: PrivacyCategory,
        value: &str,
        random: bool,
    ) -> Result<String> {
        let id = codec::id(&self.secret, category, value, random);
        for length in (10..=52).step_by(2) {
            let token = format!("⟦{}_{}⟧", category.as_str(), &id[..length]);
            let stored = if let Some(value) = self.tokens.get(&token) {
                Some(value.clone())
            } else if let Some(db) = self.database {
                db.with_connection(|db| {
                    Ok(db
                        .query_row(
                            "SELECT value FROM email_ai_privacy_tokens WHERE token=?1",
                            [&token],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()?)
                })?
            } else {
                None
            };
            if stored.as_deref().is_none_or(|previous| {
                !random && codec::normalize(category, previous) == codec::normalize(category, value)
            }) {
                self.tokens
                    .entry(token.clone())
                    .or_insert_with(|| value.to_owned());
                return Ok(token);
            }
        }
        Err(privacy_error())
    }

    pub fn protect(&mut self, text: &str) -> Result<String> {
        self.protect_kind(text, false)
    }

    fn protect_kind(&mut self, text: &str, credentials_only: bool) -> Result<String> {
        if !self.settings.enabled {
            return Ok(text.to_owned());
        }
        self.include_existing(text)?;
        let matches = detect::detect(text, &self.settings, credentials_only);
        let mut output = String::with_capacity(text.len());
        let mut offset = 0;
        for found in matches {
            output.push_str(&text[offset..found.range.start]);
            output.push_str(&self.token(
                found.category,
                &text[found.range.clone()],
                found.credential,
            )?);
            offset = found.range.end;
        }
        output.push_str(&text[offset..]);
        Ok(output)
    }

    pub fn include_existing(&mut self, text: &str) -> Result<()> {
        for (range, _) in codec::placeholders(text) {
            let token = &text[range];
            if self.tokens.contains_key(token) {
                continue;
            }
            let value = if let Some(database) = self.database {
                database.with_connection(|db| {
                    Ok(db
                        .query_row(
                            "SELECT value FROM email_ai_privacy_tokens WHERE token=?1",
                            [token],
                            |row| row.get::<_, String>(0),
                        )
                        .optional()?)
                })?
            } else {
                None
            };
            // A well-formed token already in the original mail is inert source text.
            self.tokens
                .insert(token.into(), value.unwrap_or_else(|| token.into()));
        }
        Ok(())
    }

    pub fn final_text(&mut self, text: &str) -> Result<String> {
        let protected = self.protect_kind(text, true)?;
        self.mark_sent(&protected);
        Ok(protected)
    }

    pub fn final_json(&mut self, input: &mut serde_json::Value) -> Result<()> {
        if !self.settings.enabled {
            return Ok(());
        }
        fn leaves<'v>(
            value: &'v mut serde_json::Value,
            priority: u8,
            output: &mut Vec<(u8, &'v mut String)>,
        ) {
            match value {
                serde_json::Value::String(text) => output.push((priority, text)),
                serde_json::Value::Array(values) => {
                    for value in values {
                        leaves(value, priority, output);
                    }
                }
                serde_json::Value::Object(values) => {
                    for (key, value) in values {
                        leaves(
                            value,
                            match key.as_str() {
                                "subject" => 0,
                                "body" => 1,
                                _ => priority,
                            },
                            output,
                        );
                    }
                }
                _ => {}
            }
        }
        let mut strings = Vec::new();
        leaves(input, 2, &mut strings);
        strings.sort_by_key(|(priority, _)| *priority);
        let texts: Vec<_> = strings.iter().map(|(_, text)| text.as_str()).collect();
        let protected = self.final_fragments(&texts)?;
        for ((_, text), protected) in strings.into_iter().zip(protected) {
            *text = protected;
        }
        Ok(())
    }

    pub fn final_fragments(&mut self, fragments: &[&str]) -> Result<Vec<String>> {
        let protected = self.fragments_kind(fragments, true)?;
        for text in &protected {
            self.mark_sent(text);
        }
        Ok(protected)
    }

    pub fn protect_fragments(&mut self, fragments: &[&str]) -> Result<Vec<String>> {
        self.fragments_kind(fragments, false)
    }

    fn fragments_kind(
        &mut self,
        fragments: &[&str],
        credentials_only: bool,
    ) -> Result<Vec<String>> {
        if !self.settings.enabled {
            return Ok(fragments.iter().map(|text| (*text).to_owned()).collect());
        }
        let visible = fragments.join("\n");
        self.include_existing(&visible)?;
        let found = detect::detect(&visible, &self.settings, credentials_only);
        let mut matches = Vec::new();
        for found in found {
            let token = self.token(
                found.category,
                &visible[found.range.clone()],
                found.credential,
            )?;
            matches.push((found.range, token));
        }
        let mut base = 0;
        let mut output = Vec::with_capacity(fragments.len());
        for fragment in fragments {
            let end = base + fragment.len();
            let mut protected = String::new();
            let mut offset = 0;
            for (range, token) in &matches {
                if range.start >= end || range.end <= base {
                    continue;
                }
                let start = range.start.max(base) - base;
                let finish = range.end.min(end) - base;
                protected.push_str(&fragment[offset..start]);
                if range.start >= base {
                    protected.push_str(token);
                }
                offset = finish;
            }
            protected.push_str(&fragment[offset..]);
            output.push(protected);
            base = end + 1;
        }
        Ok(output)
    }

    pub fn mark_sent(&mut self, text: &str) {
        if self.settings.enabled {
            self.sent.extend(
                codec::placeholders(text)
                    .into_iter()
                    .map(|(range, _)| text[range].to_owned()),
            );
        }
    }

    pub fn validate_response(&self, text: &str) -> Result<()> {
        if !self.settings.enabled {
            return Ok(());
        }
        for (range, _) in codec::placeholders(text) {
            if !self.sent.contains(&text[range]) {
                return Err(privacy_error());
            }
        }
        // Also catch placeholders that the model encoded as JSON Unicode escapes.
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
            self.validate_value(&value)?;
        }
        Ok(())
    }

    fn validate_value(&self, value: &serde_json::Value) -> Result<()> {
        match value {
            serde_json::Value::String(text) => {
                for (range, _) in codec::placeholders(text) {
                    if !self.sent.contains(&text[range]) {
                        return Err(privacy_error());
                    }
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    self.validate_value(value)?;
                }
            }
            serde_json::Value::Object(values) => {
                for value in values.values() {
                    self.validate_value(value)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(in crate::email_ai) fn restore(text: &str, tokens: &TokenMap) -> String {
    let mut output = String::with_capacity(text.len());
    let mut offset = 0;
    for (range, _) in codec::placeholders(text) {
        output.push_str(&text[offset..range.start]);
        output.push_str(
            tokens
                .get(&text[range.clone()])
                .map_or(&text[range.clone()], String::as_str),
        );
        offset = range.end;
    }
    output.push_str(&text[offset..]);
    output
}

pub(in crate::email_ai) fn validate_translation(source: &str, translated: &str) -> bool {
    let counts = |text: &str| {
        let mut counts = BTreeMap::new();
        for (range, _) in codec::placeholders(text) {
            *counts.entry(text[range].to_owned()).or_insert(0usize) += 1;
        }
        counts
    };
    counts(source) == counts(translated)
}

pub(in crate::email_ai) fn load_message_tokens(
    db: &Connection,
    message_id: &str,
) -> rusqlite::Result<TokenMap> {
    let mut statement = db.prepare_cached(
        "SELECT token,value FROM email_ai_privacy_token_refs WHERE message_id=?1",
    )?;
    let tokens = statement
        .query_map([message_id], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(tokens)
}

pub(in crate::email_ai) fn load_messages_tokens(
    db: &Connection,
    message_ids: &[String],
) -> rusqlite::Result<std::collections::HashMap<String, TokenMap>> {
    let mut map: std::collections::HashMap<String, TokenMap> = std::collections::HashMap::new();
    if message_ids.is_empty() {
        return Ok(map);
    }
    let ids_json = serde_json::json!(message_ids).to_string();
    let mut statement = db.prepare_cached(
        "SELECT message_id,token,value FROM email_ai_privacy_token_refs
         WHERE message_id IN (SELECT value FROM json_each(?1))",
    )?;
    let mut rows = statement.query([ids_json])?;
    while let Some(row) = rows.next()? {
        map.entry(row.get::<_, String>(0)?)
            .or_default()
            .insert(row.get::<_, String>(1)?, row.get::<_, String>(2)?);
    }
    Ok(map)
}

pub(in crate::email_ai) fn save_tokens(
    db: &Connection,
    message_id: &str,
    texts: &[&str],
    tokens: &TokenMap,
) -> Result<()> {
    db.execute(
        "DELETE FROM email_ai_privacy_token_refs WHERE message_id=?1",
        [message_id],
    )?;
    let used: BTreeSet<_> = texts
        .iter()
        .flat_map(|text| {
            codec::placeholders(text)
                .into_iter()
                .map(|(range, category)| (text[range].to_owned(), category.as_str()))
        })
        .collect();
    for (token, category) in used {
        let Some(value) = tokens.get(&token) else {
            continue;
        };
        db.execute(
            "INSERT OR IGNORE INTO email_ai_privacy_tokens(token,category,value) VALUES(?1,?2,?3)",
            params![token, category, value],
        )?;
        let previous: String = db.query_row(
            "SELECT value FROM email_ai_privacy_tokens WHERE token=?1",
            [&token],
            |row| row.get(0),
        )?;
        if codec::normalize(
            PrivacyCategory::parse(category).ok_or_else(privacy_error)?,
            &previous,
        ) != codec::normalize(
            PrivacyCategory::parse(category).ok_or_else(privacy_error)?,
            value,
        ) {
            return Err(privacy_error());
        }
        db.execute(
            "INSERT INTO email_ai_privacy_token_refs(message_id,token,value) VALUES(?1,?2,?3)",
            params![message_id, token, value],
        )?;
    }
    Ok(())
}

fn privacy_error() -> CoreError {
    CoreError::Network(
        i18n::pick(
            "隐私占位符校验失败，请重试",
            "Privacy placeholder validation failed. Try again.",
        )
        .into(),
    )
}
