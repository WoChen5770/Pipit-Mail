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
fn edit_session_restores_the_full_original_and_its_resources_after_many_saves() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let mut original = draft(&account);
    let attachment = fixture
        .sync
        .import_compose_asset(
            &original.id,
            &account,
            "original.txt",
            "text/plain",
            false,
            b"original",
        )
        .unwrap();
    let image = fixture
        .sync
        .import_compose_asset(
            &original.id,
            &account,
            "original.png",
            "image/png",
            true,
            b"image",
        )
        .unwrap();
    original.asset_ids = vec![attachment.id.clone(), image.id.clone()];
    original.html = format!(
        "<p>original</p><img src=\"pipit-cid://localhost/compose/{}\">",
        image.id
    );
    original.recipient_input.bcc = "unfinished@".into();
    original.signature_html = "<p>saved signature</p>".into();
    original.signature_automatic = Some(false);
    original.in_reply_to = Some("thread@example.test".into());
    original.references = vec!["thread@example.test".into()];
    fixture.sync.save_draft(&original, false).unwrap();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE drafts SET updated_at=17 WHERE id=?1",
                [&original.id],
            )?;
            Ok(())
        })
        .unwrap();
    original = fixture.sync.drafts(None).unwrap().remove(0);
    let session = fixture.sync.begin_draft_edit(&original).unwrap();
    assert_eq!(session.original.as_ref(), Some(&original));
    let extra = fixture
        .sync
        .import_compose_asset(
            &original.id,
            &account,
            "new.txt",
            "text/plain",
            false,
            b"new",
        )
        .unwrap();
    let mut current = original.clone();
    current.asset_ids = vec![extra.id.clone()];
    current.to.clear();
    current.recipient_input = DraftRecipientInput::default();
    current.signature_html.clear();
    current.references.clear();
    current.in_reply_to = None;
    current.send_separately = true;
    for index in 0..3 {
        current.subject = format!("edit {index}");
        current.html = format!("<p>edit {index}</p>");
        fixture
            .sync
            .save_session_draft(&current, &session.session_id, false)
            .unwrap();
    }
    fixture
        .sync
        .remove_compose_asset(&original.id, &image.id)
        .unwrap();
    assert_eq!(fixture.sync.compose_inline(&image.id).unwrap().1, b"image");
    let revision = fixture
        .database
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT revision FROM drafts WHERE id=?1",
                [&original.id],
                |row| row.get::<_, i64>(0),
            )?)
        })
        .unwrap();
    fixture
        .sync
        .discard_draft_edit(&original.id, &session.session_id)
        .unwrap();
    assert_eq!(fixture.sync.drafts(None).unwrap()[0], original);
    let assets = fixture.sync.compose_assets(&original.id).unwrap();
    assert_eq!(assets.len(), 2);
    assert!(assets.iter().all(|asset| asset.id != extra.id));
    fixture.database.with_connection(|db| {
        let state: (i64, bool, i64) = db.query_row("SELECT revision,editing,(SELECT count(*) FROM draft_edit_sessions) FROM drafts WHERE id=?1", [&original.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        assert!(state.0 > revision);
        assert!(!state.1);
        assert_eq!(state.2, 0);
        Ok(())
    }).unwrap();
    assert!(fixture
        .sync
        .save_session_draft(&current, &session.session_id, false)
        .is_err());
}

#[test]
fn unedited_new_sessions_create_no_draft_and_discard_retires_saved_mirrors() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let mut current = draft(&account);
    current.kind = ComposeKind::Reply;
    let session = fixture.sync.begin_draft_edit(&current).unwrap();
    assert!(session.original.is_none());
    assert!(fixture.sync.drafts(None).unwrap().is_empty());
    fixture
        .sync
        .save_session_draft(&current, &session.session_id, false)
        .unwrap();
    fixture.database.with_connection(|db| {
        db.execute("INSERT INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision) VALUES ('late@draft.pipit.local',?1,?2,'offline',1)", rusqlite::params![current.id, account])?;
        Ok(())
    }).unwrap();
    fixture
        .sync
        .discard_draft_edit(&current.id, &session.session_id)
        .unwrap();
    assert!(fixture.sync.drafts(None).unwrap().is_empty());
    assert!(fixture
        .sync
        .save_session_draft(&current, &session.session_id, true)
        .is_err());
    fixture
        .database
        .with_connection(|db| {
            assert!(
                db.query_row("SELECT retired FROM draft_mirrors", [], |row| row
                    .get::<_, bool>(0))?
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn failed_accept_and_discard_keep_the_recovery_point_and_current_snapshot() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let original = draft(&account);
    fixture.sync.save_draft(&original, false).unwrap();
    let session = fixture.sync.begin_draft_edit(&original).unwrap();
    let mut current = original.clone();
    current.subject = "saved edit".into();
    fixture
        .sync
        .save_session_draft(&current, &session.session_id, false)
        .unwrap();
    let saved = fixture.sync.drafts(None).unwrap().remove(0);
    fixture.database.with_connection(|db| { db.execute_batch("CREATE TRIGGER fail_finish BEFORE DELETE ON draft_edit_sessions BEGIN SELECT RAISE(ABORT,'simulated storage failure'); END;")?; Ok(()) }).unwrap();
    assert!(fixture
        .sync
        .discard_draft_edit(&original.id, &session.session_id)
        .is_err());
    current.subject = "unsaved final edit".into();
    assert!(fixture
        .sync
        .accept_draft_edit(&current, &session.session_id)
        .is_err());
    assert_eq!(fixture.sync.drafts(None).unwrap()[0], saved);
    fixture
        .database
        .with_connection(|db| {
            assert!(db.query_row(
                "SELECT editing FROM drafts WHERE id=?1",
                [&original.id],
                |row| row.get::<_, bool>(0)
            )?);
            assert_eq!(
                db.query_row("SELECT count(*) FROM draft_edit_sessions", [], |row| row
                    .get::<_, i64>(0))?,
                1
            );
            db.execute_batch("DROP TRIGGER fail_finish")?;
            Ok(())
        })
        .unwrap();
    fixture
        .sync
        .discard_draft_edit(&original.id, &session.session_id)
        .unwrap();
}

#[test]
fn crash_keeps_the_latest_save_and_releases_only_obsolete_resources() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let mut original = draft(&account);
    let asset = fixture
        .sync
        .import_compose_asset(
            &original.id,
            &account,
            "old.txt",
            "text/plain",
            false,
            b"old",
        )
        .unwrap();
    original.asset_ids.push(asset.id);
    fixture.sync.save_draft(&original, false).unwrap();
    let session = fixture.sync.begin_draft_edit(&original).unwrap();
    let mut current = original.clone();
    current.subject = "latest saved".into();
    current.asset_ids.clear();
    fixture
        .sync
        .save_session_draft(&current, &session.session_id, false)
        .unwrap();
    let unsaved = draft(&account);
    fixture.sync.begin_draft_edit(&unsaved).unwrap();
    recover_draft_editing(&fixture.database).unwrap();
    assert_eq!(fixture.sync.drafts(None).unwrap().len(), 1);
    assert_eq!(
        fixture.sync.drafts(None).unwrap()[0].subject,
        "latest saved"
    );
    assert!(fixture.sync.compose_assets(&current.id).unwrap().is_empty());
    assert!(fixture
        .sync
        .save_session_draft(&original, &session.session_id, false)
        .is_err());
    let next = fixture.sync.begin_draft_edit(&current).unwrap();
    assert_eq!(next.original.unwrap().subject, "latest saved");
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
fn account_switch_discard_restores_conflicts_without_moving_original_resources_or_uids() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let (other, _) = fixture.account("qq");
    let mut original = draft(&owner);
    let image = fixture
        .sync
        .import_compose_asset(
            &original.id,
            &owner,
            "original.png",
            "image/png",
            true,
            b"png",
        )
        .unwrap();
    original.asset_ids.push(image.id.clone());
    fixture.sync.save_draft(&original, false).unwrap();
    fixture.database.with_connection(|db| {
        db.execute("UPDATE drafts SET updated_at=21,conflict_kind='update',conflict_message_id='independent',remote_uid=4,remote_uidvalidity=10 WHERE id=?1", [&original.id])?;
        Ok(())
    }).unwrap();
    original = fixture.sync.drafts(None).unwrap().remove(0);
    let session = fixture.sync.begin_draft_edit(&original).unwrap();
    let mut current = original.clone();
    current.account_id = other;
    current.subject = "different account edit".into();
    current.asset_ids.clear();
    fixture
        .sync
        .save_session_draft(&current, &session.session_id, true)
        .unwrap();
    fixture
        .database
        .with_connection(|db| {
            let resource_owner: String = db.query_row(
                "SELECT account_id FROM compose_assets WHERE id=?1",
                [&image.id],
                |row| row.get(0),
            )?;
            assert_eq!(resource_owner, owner);
            Ok(())
        })
        .unwrap();
    fixture
        .sync
        .discard_draft_edit(&original.id, &session.session_id)
        .unwrap();
    assert_eq!(fixture.sync.drafts(None).unwrap()[0], original);
    fixture.database.with_connection(|db| {
        let state: (String, Option<String>, Option<i64>, i64) = db.query_row("SELECT conflict_kind,conflict_message_id,remote_uid,revision FROM drafts WHERE id=?1", [&original.id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))?;
        assert_eq!(state.0, "update");
        assert_eq!(state.1.as_deref(), Some("independent"));
        assert_eq!(state.2, None);
        assert!(state.3 >= 3);
        Ok(())
    }).unwrap();
}

#[test]
fn accepting_and_sending_release_original_only_assets_and_reject_old_tokens() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let mut original = draft(&account);
    let asset = fixture
        .sync
        .import_compose_asset(
            &original.id,
            &account,
            "original.txt",
            "text/plain",
            false,
            b"original",
        )
        .unwrap();
    original.asset_ids.push(asset.id);
    fixture.sync.save_draft(&original, false).unwrap();
    let first = fixture.sync.begin_draft_edit(&original).unwrap();
    let mut current = original.clone();
    current.asset_ids.clear();
    fixture
        .sync
        .accept_draft_edit(&current, &first.session_id)
        .unwrap();
    assert!(fixture.sync.compose_assets(&current.id).unwrap().is_empty());
    assert!(fixture
        .sync
        .save_session_draft(&original, &first.session_id, false)
        .is_err());
    let next = fixture.sync.begin_draft_edit(&current).unwrap();
    assert_ne!(first.session_id, next.session_id);
    fixture
        .sync
        .queue_session_send(&current, &next.session_id)
        .unwrap();
    assert_eq!(fixture.sync.outbox().unwrap().len(), 1);
    assert!(fixture.sync.drafts(None).unwrap().is_empty());
    assert!(fixture
        .sync
        .discard_draft_edit(&current.id, &next.session_id)
        .is_err());
}

#[test]
fn sending_from_a_changed_account_keeps_selected_assets_with_the_outbox_owner() {
    for save_before_send in [false, true] {
        let fixture = Fixture::new();
        let (owner, _) = fixture.account("generic");
        let (sender, _) = fixture.account("qq");
        let mut original = draft(&owner);
        let image = fixture
            .sync
            .import_compose_asset(
                &original.id,
                &owner,
                "original.png",
                "image/png",
                true,
                b"png",
            )
            .unwrap();
        original.asset_ids.push(image.id.clone());
        fixture.sync.save_draft(&original, false).unwrap();
        let session = fixture.sync.begin_draft_edit(&original).unwrap();
        let mut current = original.clone();
        current.account_id = sender.clone();
        if save_before_send {
            fixture
                .sync
                .save_session_draft(&current, &session.session_id, false)
                .unwrap();
        }
        fixture
            .sync
            .queue_session_send(&current, &session.session_id)
            .unwrap();
        assert_eq!(fixture.sync.outbox().unwrap()[0].draft.account_id, sender);
        fixture
            .database
            .with_connection(|db| {
                assert_eq!(
                    db.query_row(
                        "SELECT account_id FROM compose_assets WHERE id=?1",
                        [&image.id],
                        |row| row.get::<_, String>(0)
                    )?,
                    sender
                );
                assert_eq!(
                    db.query_row("SELECT count(*) FROM draft_edit_sessions", [], |row| row
                        .get::<_, i64>(0))?,
                    0
                );
                Ok(())
            })
            .unwrap();
        assert_eq!(fixture.sync.compose_inline(&image.id).unwrap().1, b"png");
    }
}

#[test]
fn crash_after_account_switch_transfers_retained_assets_to_the_saved_owner() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let (saved_owner, _) = fixture.account("qq");
    let mut original = draft(&owner);
    let image = fixture
        .sync
        .import_compose_asset(
            &original.id,
            &owner,
            "retained.png",
            "image/png",
            true,
            b"png",
        )
        .unwrap();
    original.asset_ids.push(image.id.clone());
    fixture.sync.save_draft(&original, false).unwrap();
    let session = fixture.sync.begin_draft_edit(&original).unwrap();
    let mut current = original.clone();
    current.account_id = saved_owner.clone();
    fixture
        .sync
        .save_session_draft(&current, &session.session_id, false)
        .unwrap();
    recover_draft_editing(&fixture.database).unwrap();
    assert_eq!(
        fixture.sync.drafts(None).unwrap()[0].account_id,
        saved_owner
    );
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                db.query_row(
                    "SELECT account_id FROM compose_assets WHERE id=?1",
                    [&image.id],
                    |row| row.get::<_, String>(0)
                )?,
                saved_owner
            );
            db.execute("DELETE FROM accounts WHERE id=?1", [&owner])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(fixture.sync.compose_inline(&image.id).unwrap().1, b"png");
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
