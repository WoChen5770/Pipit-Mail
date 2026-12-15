use super::{
    edit_sessions::{ensure_session, release_session},
    encode, ensure_draft_not_queued, insert_compose_asset, outgoing_message_id, remove_draft,
    rewrite_compose_asset_urls, validate_draft, validate_sender, ComposeAsset, Draft,
    HeldAssetRecord, HeldBatchSnapshot, QueuedSend,
};
use crate::i18n;
use crate::{
    accounts::Account,
    blobs::StoredBlob,
    mailbox::{normalize_address, MailAddress},
    sync::MailSync,
    CoreError, Result,
};
use chrono::Utc;
use rusqlite::{params, Connection};
use std::collections::HashSet;
use uuid::Uuid;

struct IndividualCopy {
    id: String,
    recipient: MailAddress,
    assets: Vec<ComposeAsset>,
    eml: StoredBlob,
}

impl MailSync {
    pub fn queue_send(&self, draft: &Draft) -> Result<()> {
        self.queue_send_with_hold(draft, None, 0).map(|_| ())
    }

    pub fn queue_session_send(&self, draft: &Draft, token: &str) -> Result<()> {
        self.queue_send_with_hold(draft, Some(token), 0).map(|_| ())
    }

    pub fn queue_send_with_hold(
        &self,
        draft: &Draft,
        token: Option<&str>,
        hold_seconds: u8,
    ) -> Result<QueuedSend> {
        validate_draft(draft)?;
        if draft.recipient_input.is_pending() {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "请先确认收件人地址",
                    "Confirm the recipient addresses first",
                )
                .into(),
            ));
        }
        let _assets = self.lock_compose_assets()?;
        let account = self.accounts.get(&draft.account_id)?;
        if !account.settings.enabled {
            return Err(CoreError::InvalidInput(
                i18n::pick("请先启用发件账户", "Enable the sending account first").into(),
            ));
        }
        let already_submitted = self.database.with_connection(|db| {
            if let Some(token) = token {
                ensure_session(db, &draft.id, token)?;
            }
            if submitted_individually(db, &draft.id)? {
                return Ok(true);
            }
            ensure_draft_not_queued(db, &draft.id)?;
            validate_sender(db, &account, draft)?;
            Ok(false)
        })?;
        let hold_until =
            (hold_seconds > 0).then(|| Utc::now().timestamp() + i64::from(hold_seconds));
        if already_submitted {
            return Ok(QueuedSend {
                id: draft.id.clone(),
                account_id: draft.account_id.clone(),
                subject: draft.subject.clone(),
                recipient_count: draft.to.len() + draft.cc.len() + draft.bcc.len(),
                send_separately: draft.send_separately,
                hold_until: None,
            });
        }

        let assets = self.compose_assets(&draft.id)?;
        let month = Utc::now().format("%Y-%m").to_string();
        let recipient_count = if draft.send_separately {
            self.queue_individual_copies(&account, draft, &assets, &month, token, hold_until)?
        } else {
            let eml = self.stage_outgoing(&account, draft, &assets, &month)?;
            self.database.with_connection(|db| {
                let transaction = db.transaction()?;
                ensure_draft_not_queued(&transaction, &draft.id)?;
                if let Some(token) = token {
                    ensure_session(&transaction, &draft.id, token)?;
                }
                validate_sender(&transaction, &account, draft)?;
                insert_outgoing(&transaction, draft, &eml, hold_until, None, None)?;
                release_session(&transaction, &draft.id)?;
                transaction.execute(
                    "DELETE FROM compose_assets WHERE compose_id=?1
                        AND id NOT IN (SELECT value FROM json_each(?2))",
                    params![draft.id, encode(&draft.asset_ids)?],
                )?;
                transaction.execute(
                    "UPDATE compose_assets SET account_id=?2 WHERE compose_id=?1",
                    params![draft.id, draft.account_id],
                )?;
                remove_draft(&transaction, &draft.id)?;
                transaction.commit()?;
                Ok(())
            })?;
            draft.to.len() + draft.cc.len() + draft.bcc.len()
        };
        self.changed(&account.id);
        Ok(QueuedSend {
            id: draft.id.clone(),
            account_id: draft.account_id.clone(),
            subject: draft.subject.clone(),
            recipient_count,
            send_separately: draft.send_separately,
            hold_until,
        })
    }

    fn queue_individual_copies(
        &self,
        account: &Account,
        draft: &Draft,
        available_assets: &[ComposeAsset],
        month: &str,
        token: Option<&str>,
        hold_until: Option<i64>,
    ) -> Result<usize> {
        if draft.to.is_empty() {
            return Err(CoreError::InvalidInput(
                i18n::pick("请至少填写一位收件人", "Enter at least one recipient").into(),
            ));
        }
        let mut seen = HashSet::new();
        let mut recipients = Vec::new();
        for recipient in &draft.to {
            if seen.insert(normalize_address(&recipient.address)?) {
                recipients.push(recipient);
            }
        }
        let assets = draft
            .asset_ids
            .iter()
            .map(|id| {
                available_assets
                    .iter()
                    .find(|asset| &asset.id == id)
                    .ok_or_else(|| {
                        CoreError::NotFound(
                            i18n::pick("草稿附件已不存在", "Draft attachment no longer exists")
                                .into(),
                        )
                    })
            })
            .collect::<Result<Vec<_>>>()?;

        let snapshot_json = if hold_until.is_some() {
            let snapshot = HeldBatchSnapshot {
                draft: draft.clone(),
                assets: assets
                    .iter()
                    .map(|asset| HeldAssetRecord::from(*asset))
                    .collect(),
            };
            Some(encode(&snapshot)?)
        } else {
            None
        };

        let mut copies = Vec::with_capacity(recipients.len());
        for recipient in recipients {
            let id = Uuid::new_v4().to_string();
            let assets = assets
                .iter()
                .map(|asset| ComposeAsset {
                    id: Uuid::new_v4().to_string(),
                    ..(**asset).clone()
                })
                .collect::<Vec<_>>();
            let copy = individual_draft(draft, &id, recipient, &assets);
            let eml = self.stage_outgoing(account, &copy, &assets, month)?;
            copies.push(IndividualCopy {
                id,
                recipient: recipient.clone(),
                assets,
                eml,
            });
        }
        let count = copies.len();

        self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            if submitted_individually(&transaction, &draft.id)? {
                return Ok(());
            }
            ensure_draft_not_queued(&transaction, &draft.id)?;
            if let Some(token) = token {
                ensure_session(&transaction, &draft.id, token)?;
            }
            validate_sender(&transaction, account, draft)?;
            transaction.execute(
                "INSERT INTO separate_draft_submissions(draft_id,account_id) VALUES (?1,?2)",
                params![draft.id, draft.account_id],
            )?;
            let batch_id = hold_until.map(|_| draft.id.as_str());
            for (index, copy) in copies.iter().enumerate() {
                let message = individual_draft(draft, &copy.id, &copy.recipient, &copy.assets);
                for asset in &copy.assets {
                    insert_compose_asset(&transaction, &copy.id, &draft.account_id, asset)?;
                }
                let batch_snapshot = if index == 0 {
                    snapshot_json.as_deref()
                } else {
                    None
                };
                insert_outgoing(
                    &transaction,
                    &message,
                    &copy.eml,
                    hold_until,
                    batch_id,
                    batch_snapshot,
                )?;
            }
            remove_draft(&transaction, &draft.id)?;
            transaction.execute(
                "DELETE FROM compose_assets WHERE compose_id=?1",
                [&draft.id],
            )?;
            transaction.commit()?;
            Ok(())
        })?;
        Ok(count)
    }

    fn stage_outgoing(
        &self,
        account: &Account,
        draft: &Draft,
        assets: &[ComposeAsset],
        month: &str,
    ) -> Result<StoredBlob> {
        let raw = self
            .build_message_with_assets(
                account,
                draft,
                &outgoing_message_id(&draft.id),
                false,
                assets,
            )?
            .formatted();
        self.blobs
            .store_eml(&account.id, &Uuid::new_v4().to_string(), month, &raw)
    }
}

fn individual_draft(
    source: &Draft,
    id: &str,
    recipient: &MailAddress,
    assets: &[ComposeAsset],
) -> Draft {
    let mut copy = Draft {
        id: id.into(),
        to: vec![recipient.clone()],
        send_separately: false,
        ..source.clone()
    };
    for (id, asset) in copy.asset_ids.iter_mut().zip(assets) {
        if asset.inline {
            let source = |origin: &str| format!("{origin}/compose/{}", asset.id);
            rewrite_compose_asset_urls(&mut copy.html, id, source);
            rewrite_compose_asset_urls(&mut copy.signature_html, id, source);
        }
        id.clone_from(&asset.id);
    }
    copy
}

fn submitted_individually(db: &Connection, id: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM separate_draft_submissions WHERE draft_id=?1)",
        [id],
        |row| row.get(0),
    )?)
}

fn insert_outgoing(
    db: &Connection,
    draft: &Draft,
    eml: &StoredBlob,
    hold_until: Option<i64>,
    batch_id: Option<&str>,
    batch_draft_json: Option<&str>,
) -> Result<()> {
    let state = if hold_until.is_some() {
        "holding"
    } else {
        "queued"
    };
    db.execute(
        "INSERT INTO outbox(id,account_id,draft_json,eml_path,state,hold_until,batch_id,batch_draft_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            draft.id,
            draft.account_id,
            encode(draft)?,
            eml.id,
            state,
            hold_until,
            batch_id,
            batch_draft_json
        ],
    )?;
    Ok(())
}
