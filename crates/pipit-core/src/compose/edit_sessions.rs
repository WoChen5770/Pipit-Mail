use super::{
    encode, ensure_draft_not_queued, persist_draft, read_draft, remove_draft, remove_staged_assets,
    validate_draft, validate_id, Draft, SELECT_DRAFT,
};
use crate::i18n;
use crate::{sync::MailSync, CoreError, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct DraftEditSession {
    pub session_id: String,
    pub draft_id: String,
    pub original: Option<Draft>,
}

#[derive(Debug, Serialize)]
pub struct DraftEditor {
    pub draft: Draft,
    pub session: DraftEditSession,
}

fn session_in(db: &Connection, id: &str) -> Result<Option<DraftEditSession>> {
    Ok(db
        .query_row(
            "SELECT session_id,draft_id,original_json FROM draft_edit_sessions WHERE draft_id=?1",
            [id],
            |row| {
                let json: Option<String> = row.get(2)?;
                let original = json
                    .map(|json| serde_json::from_str(&json))
                    .transpose()
                    .map_err(|error| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            Box::new(error),
                        )
                    })?;
                Ok(DraftEditSession {
                    session_id: row.get(0)?,
                    draft_id: row.get(1)?,
                    original,
                })
            },
        )
        .optional()?)
}

pub(super) fn begin_session_in(
    db: &Connection,
    draft: &Draft,
    origin: &str,
) -> Result<DraftEditSession> {
    ensure_draft_not_queued(db, &draft.id)?;
    if let Some(session) = session_in(db, &draft.id)? {
        return Ok(session);
    }
    let original = db
        .query_row(
            &format!("{SELECT_DRAFT} WHERE id=?1"),
            [&draft.id],
            read_draft,
        )
        .optional()?;
    let revision: i64 = db
        .query_row(
            "SELECT revision FROM drafts WHERE id=?1",
            [&draft.id],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let session_id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO draft_edit_sessions(session_id,draft_id,account_id,origin,original_json,original_revision,
             original_conflict_kind,original_conflict_message_id)
         VALUES (?1,?2,?3,?4,?5,?6,(SELECT conflict_kind FROM drafts WHERE id=?2),
             (SELECT conflict_message_id FROM drafts WHERE id=?2))",
        params![session_id, draft.id, draft.account_id, origin, original.as_ref().map(encode).transpose()?, revision],
    )?;
    if let Some(original) = &original {
        for id in &original.asset_ids {
            db.execute(
                "INSERT OR IGNORE INTO draft_edit_assets(session_id,asset_id) VALUES (?1,?2)",
                params![session_id, id],
            )?;
        }
        db.execute("UPDATE drafts SET editing=1 WHERE id=?1", [&draft.id])?;
    }
    Ok(DraftEditSession {
        session_id,
        draft_id: draft.id.clone(),
        original,
    })
}

pub(super) fn ensure_session(db: &Connection, id: &str, token: &str) -> Result<()> {
    if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM draft_edit_sessions WHERE draft_id=?1 AND session_id=?2)",
        params![id, token],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "草稿编辑会话已结束，请重新打开",
                "The draft editing session ended. Reopen the draft.",
            )
            .into(),
        ));
    }
    Ok(())
}

pub(super) fn release_session(db: &Connection, id: &str) -> Result<()> {
    let released = db.execute("DELETE FROM draft_edit_sessions WHERE draft_id=?1", [id])?;
    db.execute("UPDATE drafts SET editing=0 WHERE id=?1", [id])?;
    if released > 0 {
        db.execute(
            "UPDATE compose_assets SET account_id=(SELECT account_id FROM drafts WHERE id=?1)
             WHERE compose_id=?1 AND id IN (SELECT value FROM drafts d,json_each(d.attachments_json) WHERE d.id=?1)", [id],
        )?;
    }
    Ok(())
}

impl MailSync {
    pub fn begin_draft_edit(&self, draft: &Draft) -> Result<DraftEditSession> {
        validate_draft(draft)?;
        let _assets = self.lock_compose_assets()?;
        self.database.with_connection(|db| {
            let tx = db.transaction()?;
            let session = begin_session_in(&tx, draft, draft.kind.as_str())?;
            tx.commit()?;
            Ok(session)
        })
    }

    pub fn draft_editor(&self, draft: Draft) -> Result<DraftEditor> {
        let session = self
            .database
            .with_connection(|db| session_in(db, &draft.id))?
            .ok_or_else(|| {
                CoreError::InvalidInput(
                    i18n::pick("草稿编辑会话已结束", "The draft editing session ended").into(),
                )
            })?;
        Ok(DraftEditor { draft, session })
    }

    pub fn save_session_draft(&self, draft: &Draft, token: &str, immediate: bool) -> Result<()> {
        validate_draft(draft)?;
        let _assets = self.lock_compose_assets()?;
        self.database.with_connection(|db| {
            let tx = db.transaction()?;
            ensure_session(&tx, &draft.id, token)?;
            persist_draft(&tx, draft, immediate)?;
            tx.execute("UPDATE drafts SET editing=1 WHERE id=?1", [&draft.id])?;
            tx.commit()?;
            Ok(())
        })?;
        self.changed(&draft.account_id);
        Ok(())
    }

    // The final snapshot and release of the recovery point commit together.
    pub fn accept_draft_edit(&self, draft: &Draft, token: &str) -> Result<()> {
        validate_draft(draft)?;
        let _assets = self.lock_compose_assets()?;
        self.database.with_connection(|db| {
            let tx = db.transaction()?;
            ensure_session(&tx, &draft.id, token)?;
            persist_draft(&tx, draft, true)?;
            release_session(&tx, &draft.id)?;
            remove_staged_assets(&tx, Some(&draft.id))?;
            tx.commit()?;
            Ok(())
        })?;
        self.changed(&draft.account_id);
        Ok(())
    }

    pub fn finish_draft_edit_session(&self, id: &str, token: &str) -> Result<()> {
        let _assets = self.lock_compose_assets()?;
        self.database.with_connection(|db| {
            let tx = db.transaction()?;
            ensure_session(&tx, id, token)?;
            release_session(&tx, id)?;
            remove_staged_assets(&tx, Some(id))?;
            tx.commit()?;
            Ok(())
        })
    }

    pub fn discard_draft_edit(&self, id: &str, token: &str) -> Result<()> {
        validate_id(id)?;
        let _assets = self.lock_compose_assets()?;
        let accounts = self.database.with_connection(|db| {
            let tx = db.transaction()?;
            ensure_session(&tx, id, token)?;
            ensure_draft_not_queued(&tx, id)?;
            let session = session_in(&tx, id)?.expect("validated session");
            let current_account: Option<String> = tx.query_row("SELECT account_id FROM drafts WHERE id=?1", [id], |row| row.get(0)).optional()?;
            let original_account = session.original.as_ref().map(|draft| draft.account_id.clone());
            if let Some(original) = session.original {
                let conflict: Option<(Option<String>, Option<String>)> = tx.query_row(
                    "SELECT COALESCE(d.conflict_kind,e.original_conflict_kind),
                         CASE WHEN d.conflict_kind IS NOT NULL THEN d.conflict_message_id ELSE e.original_conflict_message_id END
                     FROM drafts d JOIN draft_edit_sessions e ON e.draft_id=d.id WHERE d.id=?1", [id], |row| Ok((row.get(0)?, row.get(1)?)),
                ).optional()?;
                let changed = persist_draft(&tx, &original, true)?;
                // Retire only revisions produced since this recovery point. Durable identities
                // also catch an APPEND whose acknowledgement arrives after the discard.
                let retired = tx.execute(
                    "UPDATE draft_mirrors SET retired=1,attempts=0,next_attempt_at=0
                     WHERE draft_id=?1 AND retired=0 AND revision>(
                         SELECT original_revision FROM draft_edit_sessions WHERE session_id=?2)",
                    params![id, token],
                )?;
                tx.execute(
                    "INSERT OR IGNORE INTO draft_cleanup(account_id,folder_id,uidvalidity,uid)
                     SELECT account_id,folder_id,uidvalidity,uid FROM draft_mirrors
                     WHERE draft_id=?1 AND retired=1 AND uidvalidity IS NOT NULL AND uid IS NOT NULL", [id],
                )?;
                tx.execute(
                    "UPDATE drafts SET remote_uid=NULL,remote_uidvalidity=NULL,remote_folder_id=NULL,
                         remote_cache_id=NULL,remote_message_id=NULL,remote_provider_id=NULL
                     WHERE id=?1 AND remote_message_id IN (SELECT message_id FROM draft_mirrors WHERE retired=1)", [id],
                )?;
                if retired > 0 && !changed {
                    tx.execute("UPDATE drafts SET revision=max(revision,synced_revision)+1,sync_now=1 WHERE id=?1", [id])?;
                }
                tx.execute("UPDATE drafts SET updated_at=?2 WHERE id=?1", params![id, original.updated_at])?;
                if let Some((Some(kind), message)) = conflict {
                    tx.execute("UPDATE drafts SET conflict_kind=?2,conflict_message_id=?3 WHERE id=?1", params![id, kind, message])?;
                }
            } else {
                remove_draft(&tx, id)?;
            }
            release_session(&tx, id)?;
            remove_staged_assets(&tx, Some(id))?;
            tx.commit()?;
            Ok((current_account, original_account))
        })?;
        for account in [accounts.0, accounts.1].into_iter().flatten() {
            self.changed(&account);
        }
        Ok(())
    }
}
