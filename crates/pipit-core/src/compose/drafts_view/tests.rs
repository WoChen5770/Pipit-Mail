use super::*;
use crate::compose::encode;
use crate::{mailbox, workflow_tests::Fixture};

fn draft_folder(fixture: &Fixture, account: &str, folder: &str, primary: bool) {
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO folders(id,account_id,name,role,uidvalidity)
             VALUES (?1,?2,?1,'drafts',10)",
                params![folder, account],
            )?;
            if primary {
                db.execute(
                    "INSERT INTO draft_mailboxes(account_id,folder_id) VALUES (?1,?2)",
                    params![account, folder],
                )?;
            }
            Ok(())
        })
        .unwrap();
}

fn local_id(fixture: &Fixture, account: &str, subject: &str, html: &str, date: i64) -> String {
    let id = Uuid::new_v4().to_string();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO drafts(id,account_id,subject,html,updated_at) VALUES (?1,?2,?3,?4,?5)",
                params![id, account, subject, html, date],
            )?;
            Ok(())
        })
        .unwrap();
    id
}

fn cached_eml(fixture: &Fixture, account: &str, id: &str, raw: &[u8]) {
    let blob = fixture
        .sync
        .blobs
        .store_eml(account, id, "2026-01", raw)
        .unwrap();
    fixture.sync.blobs.link_eml(id, &blob).unwrap();
}

#[tokio::test]
async fn preview_is_read_only_for_local_and_cached_remote_drafts() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    draft_folder(&fixture, &owner, "primary", true);
    let local = local_id(
        &fixture,
        &owner,
        "Local",
        "<p>Saved</p><script>bad()</script><img src=\"https://example.test/pixel\">",
        15,
    );
    let image = fixture
        .sync
        .import_compose_asset(&local, &owner, "logo.png", "image/png", true, b"image")
        .unwrap();
    fixture.database.with_connection(|db| {
        db.execute("UPDATE drafts SET attachments_json=?2,signature_html='<p>signature</p>',html=html || ?3 WHERE id=?1", params![local, encode(&[&image.id])?, format!("<img src=\"pipit-cid://localhost/compose/{}\">", image.id)])?;
        Ok(())
    }).unwrap();
    let before = fixture
        .database
        .with_connection(|db| local_draft(db, &local, None, None))
        .unwrap();
    let preview = fixture
        .sync
        .get_draft_preview(
            &local,
            &owner,
            Some("primary"),
            false,
            false,
            "pipit-cid://localhost",
        )
        .await
        .unwrap();
    assert!(preview.html.contains("Saved"));
    assert!(preview.html.contains("signature"));
    assert!(!preview.html.contains("bad()"));
    assert!(!preview.html.contains("example.test/pixel"));
    assert!(preview
        .html
        .contains(&format!("{COMPOSE_CID_ORIGIN}/{}", image.id)));
    assert!(preview.remote_images_blocked);
    assert_eq!(preview.assets.len(), 1);
    assert_eq!(preview.item.attachment_count, Some(1));
    assert_eq!(
        fixture
            .database
            .with_connection(|db| local_draft(db, &local, None, None))
            .unwrap(),
        before
    );

    let remote = fixture.message(&owner, "primary", "Remote", false);
    let raw = b"From: Sender <sender@example.test>\r\nTo: recipient@example.test\r\nBcc: blind@example.test\r\nSubject: Remote\r\nContent-Type: text/html\r\n\r\n<p>Cached remote body</p><script>bad()</script>";
    cached_eml(&fixture, &owner, &remote, raw);
    let remote_preview = fixture
        .sync
        .get_draft_preview(
            &remote,
            &owner,
            Some("primary"),
            true,
            false,
            "pipit-cid://localhost",
        )
        .await
        .unwrap();
    assert!(remote_preview.cached);
    assert!(remote_preview.html.contains("Cached remote body"));
    assert_eq!(remote_preview.bcc[0].address, "blind@example.test");
    assert!(!remote_preview.html.contains("bad()"));
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                db.query_row("SELECT count(*) FROM drafts", [], |row| row
                    .get::<_, i64>(0))?,
                1
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM draft_edit_sessions", [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM draft_mirrors", [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
            assert!(!db.query_row(
                "SELECT is_read FROM messages WHERE id=?1",
                [&remote],
                |row| row.get::<_, bool>(0)
            )?);
            assert_eq!(
                db.query_row("SELECT count(*) FROM pending_ops", [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
            Ok(())
        })
        .unwrap();
    assert!(fixture.sync.compose_assets(&remote).unwrap().is_empty());
    assert!(fixture
        .sync
        .get_draft_preview(
            &remote,
            &owner,
            Some("wrong-folder"),
            true,
            false,
            "pipit-cid://localhost"
        )
        .await
        .is_err());
}

#[tokio::test]
async fn uncached_preview_failure_leaves_no_editor_or_imported_resources() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    draft_folder(&fixture, &owner, "primary", true);
    let remote = fixture.message(&owner, "primary", "Uncached", false);
    let item = fixture
        .sync
        .list_draft_items(&DraftListRequest::default())
        .unwrap()
        .items
        .remove(0);
    assert_eq!(item.snippet, None);
    assert_eq!(item.attachment_count, None);
    assert!(fixture
        .sync
        .get_draft_preview(
            &remote,
            &owner,
            Some("primary"),
            true,
            false,
            "pipit-cid://localhost"
        )
        .await
        .is_err());
    assert!(fixture.sync.drafts(None).unwrap().is_empty());
    assert!(fixture.sync.compose_assets(&remote).unwrap().is_empty());
}

#[test]
fn queries_scope_counts_and_paginate_logical_drafts() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let (offline, _) = fixture.account("qq");
    draft_folder(&fixture, &owner, "primary", true);
    draft_folder(&fixture, &owner, "extra", false);
    let local = local_id(
        &fixture,
        &owner,
        "Planning",
        "<p>Budget &amp; resources</p>",
        20,
    );
    let other = local_id(&fixture, &offline, "Other account", "<p>Budget</p>", 25);
    let mirror = fixture.message(&owner, "primary", "Planning", false);
    let independent = fixture.message(&owner, "primary", "Planning", false);
    let remote = fixture.message(&owner, "extra", "Extra", false);
    fixture
        .database
        .with_connection(|db| {
            let header = format!("{local}-1@draft.pipit.local");
            db.execute(
                "UPDATE messages SET message_id_header=?2 WHERE id=?1",
                params![mirror, format!("<{}>", header.to_ascii_uppercase())],
            )?;
            db.execute(
            "INSERT INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision,retired)
             VALUES (?1,?2,?3,'primary',1,0)",
            params![header, local, owner],
        )?;
            db.execute(
                "UPDATE messages SET date=20,body_text='Budget & resources',
                bcc_json='[{\"name\":\"François\",\"address\":\"blind@example.test\"}]'
             WHERE id=?1",
                [&independent],
            )?;
            // Provider-collapsed cache records can have placements in multiple folders.
            db.execute(
                "INSERT INTO message_folders(message_id,folder_id,uidvalidity,uid)
             VALUES (?1,'extra',10,100)",
                [&independent],
            )?;
            db.execute(
                "UPDATE drafts SET sync_error='retry',conflict_kind='delete' WHERE id=?1",
                [&local],
            )?;
            Ok(())
        })
        .unwrap();

    let sync = &fixture.sync;
    let page = sync.list_draft_items(&DraftListRequest::default()).unwrap();
    assert_eq!((page.total, page.matching), (4, 4));
    assert_eq!(page.items[0].id, remote);
    assert_eq!(page.items[1].id, other);
    let mut tied = [independent.as_str(), local.as_str()];
    tied.sort_unstable();
    assert_eq!([page.items[2].id.as_str(), page.items[3].id.as_str()], tied);
    let primary = sync
        .list_draft_items(&DraftListRequest {
            account_id: Some(owner.clone()),
            query: Some("  budget & resources  ".into()),
            offset: Some(1),
            limit: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert_eq!((primary.total, primary.matching), (2, 2));
    assert_eq!(primary.items[0].id, tied[1]);
    let blind = sync
        .list_draft_items(&DraftListRequest {
            account_id: Some(owner.clone()),
            folder_id: Some("extra".into()),
            query: Some("FRANÇOIS".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!((blind.total, blind.matching), (2, 1));
    assert_eq!(blind.items[0].id, independent);
    assert_eq!(blind.items[0].folder_id.as_deref(), Some("extra"));
    assert!(blind.items[0].remote);

    let mailboxes = sync.get_draft_mailboxes().unwrap();
    assert_eq!(mailboxes.len(), 2);
    for (account, folder, total) in [(&owner, Some("primary"), 2), (&offline, None, 1)] {
        assert!(mailboxes.iter().any(|item| {
            item.account_id == *account
                && item.folder_id.as_deref() == folder
                && item.total == total
        }));
    }
    let sidebar = mailbox::sidebar_totals(&fixture.database).unwrap();
    assert_eq!(sidebar.folders["primary"], 2);
    assert_eq!(sidebar.folders["extra"], 2);
    let wrong_scope = sync
        .list_draft_items(&DraftListRequest {
            account_id: Some(offline),
            folder_id: Some("primary".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(wrong_scope.total, 0);
    let saved = page.items.iter().find(|item| item.id == local).unwrap();
    assert_eq!(saved.sync_error.as_deref(), Some("retry"));
    assert_eq!(saved.conflict_kind.as_deref(), Some("delete"));
}

#[tokio::test]
async fn scoped_actions_check_account_and_folder_and_retire_cached_placements() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let (other, other_inbox) = fixture.account("qq");
    draft_folder(&fixture, &owner, "primary", true);
    draft_folder(&fixture, &owner, "extra", false);
    let local = local_id(&fixture, &owner, "Local", "<p>Saved</p>", 10);
    let remote = fixture.message(&owner, "extra", "Remote", false);
    let unrelated = fixture.message(&other, &other_inbox, "Unrelated", false);
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE messages SET message_id_header='shared@example.test' WHERE id IN (?1,?2)",
                params![remote, unrelated],
            )?;
            Ok(())
        })
        .unwrap();

    let sync = &fixture.sync;
    assert!(sync
        .open_draft_item(&local, &other, None, false)
        .await
        .is_err());
    assert!(sync
        .open_draft_item(&local, &owner, Some("extra"), false)
        .await
        .is_err());
    assert!(sync
        .open_draft_item(&remote, &other, None, true)
        .await
        .is_err());
    assert!(sync
        .delete_draft_item(&remote, &owner, Some("primary"), true)
        .is_err());
    assert!(sync
        .delete_draft_item(&remote, &other, Some("extra"), true)
        .is_err());
    assert_eq!(
        sync.open_draft_item(&local, &owner, Some("primary"), false)
            .await
            .unwrap()
            .html,
        "<p>Saved</p>"
    );
    assert!(sync
        .delete_draft_item(&local, &owner, Some("primary"), false)
        .is_err());
    sync.delete_draft_item(&remote, &owner, Some("extra"), true)
        .unwrap();

    let page = sync.list_draft_items(&DraftListRequest::default()).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.items[0].id, local);
    let visible =
        mailbox::summaries(&fixture.database, &[remote.clone(), unrelated.clone()]).unwrap();
    assert_eq!(
        visible.iter().map(|m| &m.id).collect::<Vec<_>>(),
        [&unrelated]
    );
    fixture
        .database
        .with_connection(|db| {
            assert!(local_draft(db, &local, Some(&owner), None)?.editing);
            let placement = db.query_row(
                "SELECT account_id,folder_id,uidvalidity,uid FROM draft_cleanup",
                [],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )?;
            assert_eq!(placement, (owner, "extra".into(), 10, 1));
            let cached = db.query_row("SELECT id FROM messages WHERE id=?1", [&remote], |r| {
                r.get::<_, String>(0)
            })?;
            assert_eq!(cached, remote);
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn cached_mime_import_is_atomic_and_saves_an_unchanged_baseline() {
    const RAW: &[u8] = b"From: Remote Alias <alias@example.test>\r\n\
        To: To <to@example.test>\r\nCc: cc@example.test\r\nBcc: blind@example.test\r\n\
        Subject: Remote draft\r\nMessage-ID: <server@example.test>\r\n\
        In-Reply-To: <parent@example.test>\r\nReferences: <root@example.test> <parent@example.test>\r\n\
        MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=outer\r\n\r\n\
        --outer\r\nContent-Type: multipart/related; boundary=inner\r\n\r\n\
        --inner\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
        <p>Still writing</p><script>removed</script><img src=\"cid:logo@example.test\">\r\n\
        --inner\r\nContent-Type: image/png\r\nContent-ID: <logo@example.test>\r\n\
        Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--inner--\r\n\
        --outer\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=work.bin\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--outer--\r\n";
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    draft_folder(&fixture, &owner, "primary", true);
    let id = fixture.message(&owner, "primary", "Envelope", false);
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE messages SET date=123,message_id_header='server@example.test',
                provider_message_id='provider-draft' WHERE id=?1",
                [&id],
            )?;
            db.execute(
                "INSERT INTO account_aliases(id,account_id,email,address_key,send_enabled)
             VALUES ('alias',?1,'alias@example.test','alias@example.test',1)",
                [&owner],
            )?;
            db.execute_batch(
                "CREATE TRIGGER abort_import BEFORE INSERT ON drafts BEGIN
                SELECT RAISE(ABORT, 'test import rollback');
             END;",
            )?;
            Ok(())
        })
        .unwrap();
    cached_eml(&fixture, &owner, &id, RAW);
    let sync = &fixture.sync;
    assert!(sync
        .open_draft_item(&id, &owner, Some("primary"), true)
        .await
        .is_err());
    assert!(sync.compose_assets(&id).unwrap().is_empty());
    assert!(
        sync.list_draft_items(&DraftListRequest::default())
            .unwrap()
            .items[0]
            .remote
    );
    fixture
        .database
        .with_connection(|db| {
            db.execute_batch("DROP TRIGGER abort_import")?;
            Ok(())
        })
        .unwrap();

    let draft = sync
        .open_draft_item(&id, &owner, Some("primary"), true)
        .await
        .unwrap();
    assert_eq!(draft.id, id);
    assert_eq!(draft.updated_at, 123);
    assert_eq!(draft.subject, "Remote draft");
    assert_eq!(draft.to[0].address, "to@example.test");
    assert_eq!(draft.cc[0].address, "cc@example.test");
    assert_eq!(draft.bcc[0].address, "blind@example.test");
    assert_eq!(draft.in_reply_to.as_deref(), Some("parent@example.test"));
    assert_eq!(
        draft.references,
        ["root@example.test", "parent@example.test"]
    );
    assert_eq!(
        draft.sender.as_ref().unwrap().alias_id.as_deref(),
        Some("alias")
    );
    assert_eq!(draft.sender.as_ref().unwrap().display_name, "Remote Alias");
    assert!(draft.html.contains("Still writing"));
    assert!(!draft.html.contains("removed"));
    assert_eq!(draft.asset_ids.len(), 2);
    let assets = sync.compose_assets(&draft.id).unwrap();
    assert!(assets[0].inline);
    assert!(draft
        .html
        .contains(&format!("{COMPOSE_CID_ORIGIN}/{}", assets[0].id)));
    assert_eq!(
        sync.compose_inline(&assets[0].id).unwrap().1,
        b"\x89PNG\r\n\x1a\n"
    );
    assert_eq!(assets[1].filename, "work.bin");
    assert_eq!(
        sync.blobs.read_attachment(&assets[1].hash).unwrap(),
        [0, 1, 2]
    );
    sync.save_draft(&draft, true).unwrap();
    fixture
        .database
        .with_connection(|db| {
            let saved = local_draft(db, &id, Some(&owner), None)?;
            assert_eq!(saved.draft, draft);
            assert!(saved.editing);
            assert_eq!((saved.revision, saved.synced_revision), (1, 1));
            assert_eq!(saved.remote_provider_id.as_deref(), Some("provider-draft"));
            assert!(
                !db.query_row("SELECT sync_now FROM drafts WHERE id=?1", [&id], |r| r
                    .get::<_, bool>(0))?
            );
            Ok(())
        })
        .unwrap();
    let page = sync.list_draft_items(&DraftListRequest::default()).unwrap();
    assert_eq!(page.total, 1);
    assert!(!page.items[0].remote);
}

#[tokio::test]
async fn reconciliation_preserves_pending_edits_and_honors_both_conflict_choices() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let (other, _) = fixture.account("qq");
    draft_folder(&fixture, &owner, "primary", true);
    let id = local_id(&fixture, &owner, "Local", "<p>Saved</p>", 10);
    let remote = fixture.message(&owner, "primary", "Replacement", false);
    cached_eml(
        &fixture,
        &owner,
        &remote,
        b"Subject: Server\r\nFrom: sender@example.test\r\n\r\nServer body",
    );
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE drafts SET synced_revision=revision,editing=1 WHERE id=?1",
                [&id],
            )?;
            Ok(())
        })
        .unwrap();
    let sync = &fixture.sync;
    assert!(sync.adopt_remote_draft(&id, &remote).await.is_err());
    fixture.database.with_connection(|db| {
        db.execute(
            "UPDATE drafts SET editing=0,recipient_input_json='{\"to\":\"unfinished\"}' WHERE id=?1",
            [&id],
        )?;
        Ok(())
    }).unwrap();
    assert!(sync.adopt_remote_draft(&id, &remote).await.is_err());
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE drafts SET conflict_kind='update',conflict_message_id=?2 WHERE id=?1",
                params![id, remote],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(sync
        .resolve_draft_conflict(&id, &other, true)
        .await
        .is_err());
    sync.resolve_draft_conflict(&id, &owner, true)
        .await
        .unwrap();
    fixture
        .database
        .with_connection(|db| {
            let saved = local_draft(db, &id, Some(&owner), None)?;
            assert_eq!(saved.draft.subject, "Server");
            assert_eq!(saved.draft.recipient_input, DraftRecipientInput::default());
            assert_eq!(saved.remote_cache_id.as_deref(), Some(remote.as_str()));
            assert_eq!(saved.revision, saved.synced_revision);
            assert_eq!(saved.conflict_kind, None);
            db.execute(
                "UPDATE drafts SET conflict_kind='delete' WHERE id=?1",
                [&id],
            )?;
            Ok(())
        })
        .unwrap();
    sync.resolve_draft_conflict(&id, &owner, false)
        .await
        .unwrap();
    fixture
        .database
        .with_connection(|db| {
            let saved = local_draft(db, &id, Some(&owner), None)?;
            assert_eq!(saved.draft.subject, "Server");
            assert!(saved.revision > saved.synced_revision);
            assert_eq!(saved.remote_cache_id, None);
            assert_eq!(saved.conflict_kind, None);
            assert!(
                db.query_row("SELECT sync_now FROM drafts WHERE id=?1", [&id], |r| r
                    .get::<_, bool>(0))?
            );
            db.execute(
                "UPDATE drafts SET conflict_kind='delete' WHERE id=?1",
                [&id],
            )?;
            Ok(())
        })
        .unwrap();
    sync.resolve_draft_conflict(&id, &owner, true)
        .await
        .unwrap();
    assert_eq!(
        sync.list_draft_items(&DraftListRequest::default())
            .unwrap()
            .total,
        0
    );
}

#[tokio::test]
async fn prepared_adoption_rechecks_the_editor_revision_and_remote_placement() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    draft_folder(&fixture, &owner, "primary", true);
    let id = local_id(&fixture, &owner, "Original", "<p>Original</p>", 10);
    let remote = fixture.message(&owner, "primary", "Replacement", false);
    cached_eml(&fixture, &owner, &remote, b"Subject: Server\r\n\r\nUpdated");
    let (local, source) = fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE drafts SET synced_revision=revision WHERE id=?1",
                [&id],
            )?;
            let local = local_draft(db, &id, Some(&owner), None)?;
            let source = conflict_source(db, &local, &remote)?;
            Ok((local, source))
        })
        .unwrap();
    let sync = &fixture.sync;
    let prepared = sync.prepare_remote_draft(&source).await.unwrap();
    fixture
        .database
        .with_connection(|db| {
            db.execute("UPDATE drafts SET editing=1 WHERE id=?1", [&id])?;
            assert!(adopt_prepared_draft(db, &local, &source, &prepared).is_err());
            db.execute("UPDATE drafts SET editing=0,revision=2 WHERE id=?1", [&id])?;
            assert!(adopt_prepared_draft(db, &local, &source, &prepared).is_err());
            db.execute("UPDATE drafts SET revision=1 WHERE id=?1", [&id])?;
            db.execute(
                "UPDATE message_folders SET uid=3 WHERE message_id=?1",
                [&remote],
            )?;
            assert!(adopt_prepared_draft(db, &local, &source, &prepared).is_err());
            assert_eq!(
                local_draft(db, &id, Some(&owner), None)?.draft.subject,
                "Original"
            );
            Ok(())
        })
        .unwrap();
    sync.adopt_remote_draft(&id, &remote).await.unwrap();
    fixture
        .database
        .with_connection(|db| {
            let current = local_draft(db, &id, Some(&owner), None)?;
            assert_eq!(current.draft.subject, "Server");
            assert_eq!(current.remote_uid, Some(3));
            assert!(!current.editing);
            assert_eq!(current.revision, current.synced_revision);
            Ok(())
        })
        .unwrap();
}
