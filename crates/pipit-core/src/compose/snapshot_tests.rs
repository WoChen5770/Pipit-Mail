use super::{recover_draft_editing, ComposeFile, ComposeKind, Draft, DraftRecipientInput};
use crate::{mailbox::MailAddress, workflow_tests::Fixture};
use uuid::Uuid;

fn draft(account_id: &str) -> Draft {
    Draft {
        id: Uuid::new_v4().to_string(),
        account_id: account_id.into(),
        subject: "本机草稿".into(),
        to: vec![MailAddress {
            name: String::new(),
            address: "recipient@example.test".into(),
        }],
        cc: vec![],
        bcc: vec![],
        recipient_input: DraftRecipientInput::default(),
        html: "<p>正文</p>".into(),
        asset_ids: vec![],
        in_reply_to: None,
        references: vec![],
        signature_id: None,
        signature_html: String::new(),
        kind: ComposeKind::New,
        sender: None,
        signature_automatic: None,
        send_separately: false,
        updated_at: 0,
    }
}

#[test]
fn unchanged_saves_keep_order_and_unfinished_addresses_only_change_the_local_snapshot() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let mut draft = draft(&account);
    fixture.sync.save_draft(&draft, false).unwrap();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE drafts SET updated_at=10,synced_revision=revision WHERE id=?1",
                [&draft.id],
            )?;
            Ok(())
        })
        .unwrap();
    fixture.sync.save_draft(&draft, true).unwrap();
    let saved = fixture.sync.drafts(Some(&account)).unwrap().remove(0);
    assert_eq!(saved.updated_at, 10);

    draft.recipient_input.bcc = "work in progress@".into();
    fixture.sync.save_open_draft(&draft, true).unwrap();
    recover_draft_editing(&fixture.database).unwrap();
    let recovered = fixture.sync.drafts(Some(&account)).unwrap().remove(0);
    assert_eq!(recovered.recipient_input, draft.recipient_input);
    assert!(recovered.updated_at > saved.updated_at);
    assert!(recovered.bcc.is_empty());
    assert!(fixture.sync.queue_send(&recovered).is_err());
    fixture
        .database
        .with_connection(|db| {
            let state: (i64, i64, bool, bool) = db.query_row(
                "SELECT revision,synced_revision,sync_now,editing FROM drafts WHERE id=?1",
                [&draft.id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            assert_eq!(state, (1, 1, false, false));
            Ok(())
        })
        .unwrap();
}

#[test]
fn last_saved_snapshot_holds_assets_through_an_unsaved_removal_and_restart() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let mut draft = draft(&account);
    let asset = fixture
        .sync
        .import_compose_asset(&draft.id, &account, "logo.png", "image/png", true, b"png")
        .unwrap();
    draft.asset_ids.push(asset.id.clone());
    fixture.sync.save_open_draft(&draft, false).unwrap();
    fixture
        .sync
        .remove_compose_asset(&draft.id, &asset.id)
        .unwrap();
    draft.asset_ids.clear();
    recover_draft_editing(&fixture.database).unwrap();

    let recovered = fixture.sync.drafts(None).unwrap().remove(0);
    assert_eq!(
        recovered.asset_ids.as_slice(),
        std::slice::from_ref(&asset.id)
    );
    assert_eq!(fixture.sync.compose_inline(&asset.id).unwrap().1, b"png");
    fixture.sync.save_draft(&draft, true).unwrap();
    assert!(fixture.sync.compose_assets(&draft.id).unwrap().is_empty());
    assert!(fixture.sync.drafts(None).unwrap()[0].asset_ids.is_empty());
}

#[test]
fn oversize_batch_leaves_the_existing_selection_available() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let draft = draft(&account);
    let first = fixture
        .sync
        .import_compose_asset(
            &draft.id,
            &account,
            "saved.txt",
            "text/plain",
            false,
            b"saved",
        )
        .unwrap();
    let large = vec![0; 13 * 1024 * 1024];
    let file = ComposeFile {
        filename: "large.txt",
        mime_type: "text/plain",
        inline: false,
        bytes: &large,
    };
    assert!(fixture
        .sync
        .import_compose_assets(
            &draft.id,
            &account,
            std::slice::from_ref(&first.id),
            &[file, file],
        )
        .is_err());
    let assets = fixture.sync.compose_assets(&draft.id).unwrap();
    assert_eq!(assets.len(), 1);
    assert_eq!(assets[0].id, first.id);
}

#[test]
fn queue_failure_rolls_back_the_draft_and_its_assets() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let mut draft = draft(&account);
    let asset = fixture
        .sync
        .import_compose_asset(
            &draft.id,
            &account,
            "saved.txt",
            "text/plain",
            false,
            b"saved",
        )
        .unwrap();
    draft.asset_ids.push(asset.id.clone());
    fixture.sync.save_draft(&draft, false).unwrap();
    fixture.database.with_connection(|db| {
        db.execute_batch(
            "CREATE TRIGGER reject_outbox BEFORE INSERT ON outbox BEGIN SELECT RAISE(ABORT,'fixture'); END;",
        )?;
        Ok(())
    }).unwrap();
    assert!(fixture.sync.queue_send(&draft).is_err());
    assert_eq!(
        fixture.sync.drafts(None).unwrap()[0].asset_ids.as_slice(),
        std::slice::from_ref(&asset.id)
    );
    assert_eq!(
        fixture.sync.compose_assets(&draft.id).unwrap()[0].id,
        asset.id
    );
    assert!(fixture.sync.outbox().unwrap().is_empty());
    fixture
        .database
        .with_connection(|db| {
            db.execute_batch("DROP TRIGGER reject_outbox")?;
            Ok(())
        })
        .unwrap();
    fixture.sync.queue_send(&draft).unwrap();
    assert!(fixture.sync.drafts(None).unwrap().is_empty());
    assert_eq!(
        fixture.sync.outbox().unwrap()[0].draft.asset_ids,
        [asset.id]
    );
}
