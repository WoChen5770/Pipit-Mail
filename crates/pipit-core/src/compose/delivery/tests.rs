use super::*;
use crate::{
    aliases::{self, AccountAlias},
    compose::{ComposeKind, DraftSender, SIGNATURE_SLOT},
    mailbox::MailAddress,
    signatures,
    workflow_tests::Fixture,
};
use mail_parser::MessageParser;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

async fn smtp_fixture(
    sync: &MailSync,
    account: &Account,
    work: &Work,
    raw: &[u8],
    status: &'static str,
) -> std::result::Result<(), (CoreError, bool)> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        stream.write_all(b"220 localhost ESMTP\r\n").await.unwrap();
        let mut line = String::new();
        let mut mime = String::new();
        let mut in_data = false;
        let mut envelope_sender = String::new();
        loop {
            line.clear();
            if stream.read_line(&mut line).await.unwrap() == 0 {
                break;
            }
            if in_data {
                if line == ".\r\n" {
                    stream.write_all(status.as_bytes()).await.unwrap();
                    in_data = false;
                } else {
                    mime.push_str(
                        line.strip_prefix("..")
                            .map_or(line.as_str(), |rest| &line[line.len() - rest.len() - 1..]),
                    );
                }
            } else {
                let response = if line.starts_with("EHLO ") {
                    "250 localhost\r\n"
                } else if line.starts_with("MAIL FROM:") {
                    envelope_sender = line.trim().into();
                    "250 OK\r\n"
                } else if line.starts_with("RCPT TO:") || line == "RSET\r\n" {
                    "250 OK\r\n"
                } else if line == "DATA\r\n" {
                    in_data = true;
                    "354 end with dot\r\n"
                } else if line == "QUIT\r\n" {
                    stream
                        .write_all(b"221 Closing connection\r\n")
                        .await
                        .unwrap();
                    break;
                } else {
                    panic!("unexpected SMTP command {line:?}");
                };
                stream.write_all(response.as_bytes()).await.unwrap();
            }
        }
        (envelope_sender, mime)
    });
    let transport = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous("127.0.0.1")
        .port(port)
        .build();
    let envelope = submission_envelope(account, &work.draft).unwrap();
    let result = submit_smtp(sync, account, work, &transport, &envelope, raw).await;
    transport.shutdown().await;
    let (envelope_sender, mime) = server.await.unwrap();
    assert_eq!(envelope_sender, "MAIL FROM:<sender@example.test>");
    let parsed = MessageParser::default().parse(mime.as_bytes()).unwrap();
    let from = parsed.from().unwrap().first().unwrap();
    assert_eq!(from.address(), Some("Support+Sales@example.test"));
    assert_eq!(from.name(), Some("Saved Support"));
    assert!(parsed.bcc().is_none());
    assert_signature_position(&parsed);
    result
}

fn assert_signature_position(parsed: &mail_parser::Message<'_>) {
    let html = parsed.body_html(0).unwrap();
    assert_eq!(
        html,
        "<p>New text</p><p>Saved signature</p><blockquote><p>Original text</p></blockquote>"
    );
    let plain = parsed.body_text(0).unwrap();
    let signature = plain.find("Saved signature").unwrap();
    assert_eq!(plain.matches("Saved signature").count(), 1);
    assert!(plain.find("New text").unwrap() < signature);
    assert!(signature < plain.find("Original text").unwrap());
}

#[tokio::test]
async fn aliased_drafts_retries_and_accepted_mail_keep_the_sender_and_signature_snapshot() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let (other_owner, _) = fixture.account("qq");
    let alias = aliases::save(
        &fixture.database,
        AccountAlias {
            id: String::new(),
            account_id: owner.clone(),
            email: "Support+Sales@example.test".into(),
            display_name: "Saved Support".into(),
            send_enabled: true,
        },
    )
    .unwrap();
    let sync = &fixture.sync;
    let mut account = sync.accounts.get(&owner).unwrap();
    account.settings.auto_saves_sent = true;
    let draft = Draft {
        id: Uuid::new_v4().to_string(),
        account_id: owner.clone(),
        to: vec![MailAddress {
            name: "".into(),
            address: "recipient@example.test".into(),
        }],
        bcc: vec![MailAddress {
            name: "".into(),
            address: "hidden@example.test".into(),
        }],
        cc: vec![],
        subject: "Delivery test".into(),
        html: format!(
            "<p>New text</p>{SIGNATURE_SLOT}<blockquote><p>Original text</p></blockquote>"
        ),
        asset_ids: vec![],
        in_reply_to: None,
        references: vec![],
        signature_id: None,
        signature_html: "<p>Saved signature</p>".into(),
        kind: ComposeKind::Reply,
        sender: Some(DraftSender {
            alias_id: Some(alias.id.clone()),
            email: alias.email.clone(),
            display_name: alias.display_name.clone(),
        }),
        signature_automatic: Some(true),
        recipient_input: Default::default(),
        send_separately: false,
        updated_at: 0,
    };
    let foreign = Draft {
        account_id: other_owner,
        ..draft.clone()
    };
    assert!(sync.queue_send(&foreign).is_err());
    sync.save_draft(&draft, true).unwrap();
    let saved = sync.drafts(Some(&owner)).unwrap().remove(0);
    assert_eq!(saved.sender.as_ref().unwrap().email, alias.email);
    assert_eq!(saved.signature_automatic, Some(true));
    signatures::save_global(&fixture.database, "<p>Replacement</p>".into()).unwrap();
    let mirror = sync
        .build_message(&account, &saved, "fixture@draft.pipit.local", true)
        .unwrap()
        .formatted();
    let parsed = MessageParser::default().parse(&mirror).unwrap();
    assert_eq!(
        parsed.from().unwrap().first().unwrap().address(),
        Some(alias.email.as_str())
    );
    assert!(parsed.bcc().is_some());
    assert_signature_position(&parsed);

    sync.queue_send(&saved).unwrap();
    let eml_path = fixture
        .database
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT eml_path FROM outbox WHERE id=?1",
                [&draft.id],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    let mut work = Work {
        id: draft.id,
        draft: saved,
        eml_path,
        accepted: false,
        batch_id: None,
    };
    let raw = sync.blobs.read_eml(&work.eml_path).unwrap();
    let (error, uncertain) = smtp_fixture(sync, &account, &work, &raw, "451 Try again later\r\n")
        .await
        .unwrap_err();
    assert!(!uncertain && matches!(error, CoreError::Network(_)));
    record_delivery_failure(sync, &work.id, &error, uncertain).unwrap();
    assert_eq!(sync.outbox().unwrap()[0].state, "retry");
    sync.retry_outgoing(&work.id).unwrap();

    let (rejection, uncertain) = smtp_fixture(
        sync,
        &account,
        &work,
        &raw,
        "553 This From address is not authorized\r\n",
    )
    .await
    .unwrap_err();
    assert!(!uncertain && rejection.to_string().contains("选择其他发件地址"));
    record_delivery_failure(sync, &work.id, &rejection, uncertain).unwrap();
    assert_eq!(sync.outbox().unwrap()[0].state, "failed");
    assert_eq!(
        sync.outbox().unwrap()[0]
            .draft
            .sender
            .as_ref()
            .unwrap()
            .email,
        alias.email
    );
    let edit = sync.edit_outgoing(&work.id).unwrap();
    assert_eq!(edit.sender.as_ref().unwrap().email, alias.email);
    sync.queue_send(&edit).unwrap();
    work.eml_path = fixture
        .database
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT eml_path FROM outbox WHERE id=?1",
                [&work.id],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    let raw = sync.blobs.read_eml(&work.eml_path).unwrap();

    aliases::save(
        &fixture.database,
        AccountAlias {
            send_enabled: false,
            ..alias.clone()
        },
    )
    .unwrap();
    let (error, uncertain) = send_smtp(sync, &account, &work, &raw).await.unwrap_err();
    assert!(!uncertain && error.to_string().contains("发件别名"));
    aliases::save(&fixture.database, alias.clone()).unwrap();
    smtp_fixture(sync, &account, &work, &raw, "250 Accepted\r\n")
        .await
        .unwrap();
    sync.record_smtp_acceptance(&work.id).unwrap();
    work.accepted = true;
    aliases::delete(&fixture.database, &owner, &alias.id).unwrap();
    deliver(sync, &account, &work).await.unwrap();
    assert!(sync.outbox().unwrap().is_empty());
}

fn multi_recipient_draft(owner: &str) -> Draft {
    Draft {
        id: Uuid::new_v4().to_string(),
        account_id: owner.into(),
        subject: "Separate delivery".into(),
        to: [
            "first@example.test",
            "second@example.test",
            "FIRST@example.test",
        ]
        .into_iter()
        .map(|address| MailAddress {
            name: String::new(),
            address: address.into(),
        })
        .collect(),
        cc: vec![],
        bcc: vec![],
        html: "<p>Message body</p>".into(),
        asset_ids: vec![],
        in_reply_to: None,
        references: vec![],
        signature_id: None,
        signature_html: "<p>Signature</p>".into(),
        kind: ComposeKind::New,
        sender: None,
        signature_automatic: Some(true),
        recipient_input: Default::default(),
        send_separately: true,
        updated_at: 0,
    }
}

#[test]
fn separate_submission_is_atomic_and_keeps_each_recipient_and_assets_independent() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let sync = &fixture.sync;
    let account = sync.accounts.get(&owner).unwrap();
    let mut draft = multi_recipient_draft(&owner);
    let image = sync
        .import_compose_asset(&draft.id, &owner, "image.png", "image/png", true, b"png")
        .unwrap();
    draft.asset_ids.push(image.id.clone());
    draft.html.push_str(&format!(
        r#"<img src="http://pipit-cid.localhost/compose/{}">"#,
        image.id
    ));
    sync.save_draft(&draft, false).unwrap();
    assert!(sync.drafts(Some(&owner)).unwrap()[0].send_separately);

    let mut with_cc = draft.clone();
    with_cc.cc.push(draft.to[0].clone());
    assert!(sync.queue_send(&with_cc).is_err());
    fixture
        .database
        .with_connection(|db| {
            db.execute_batch(
                "CREATE TRIGGER reject_second BEFORE INSERT ON outbox
             WHEN instr(NEW.draft_json,'second@example.test')>0
             BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    assert!(sync.queue_send(&draft).is_err());
    assert!(sync.outbox().unwrap().is_empty());
    assert_eq!(sync.drafts(Some(&owner)).unwrap()[0].id, draft.id);
    assert_eq!(sync.compose_assets(&draft.id).unwrap()[0].id, image.id);
    fixture
        .database
        .with_connection(|db| {
            db.execute_batch("DROP TRIGGER reject_second;")?;
            Ok(())
        })
        .unwrap();

    sync.queue_send(&draft).unwrap();
    sync.queue_send(&draft).unwrap();
    assert!(sync.drafts(Some(&owner)).unwrap().is_empty());
    assert!(sync.compose_assets(&draft.id).unwrap().is_empty());
    assert!(sync.save_draft(&draft, false).is_err());
    let mut outgoing = sync.outbox().unwrap();
    outgoing.sort_by(|left, right| left.draft.to[0].address.cmp(&right.draft.to[0].address));
    assert_eq!(outgoing.len(), 2);
    for (item, recipient) in outgoing
        .iter()
        .zip(["first@example.test", "second@example.test"])
    {
        let envelope = submission_envelope(&account, &item.draft).unwrap();
        assert_eq!(envelope.to().len(), 1);
        assert_eq!(envelope.to()[0].to_string(), recipient);
        let eml_path: String = fixture
            .database
            .with_connection(|db| {
                Ok(db.query_row(
                    "SELECT eml_path FROM outbox WHERE id=?1",
                    [&item.id],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        let raw = sync.blobs.read_eml(&eml_path).unwrap();
        let mime = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(mime.to().unwrap().iter().count(), 1);
        assert_eq!(
            mime.to().unwrap().first().unwrap().address(),
            Some(recipient)
        );
        assert!(mime.cc().is_none() && mime.bcc().is_none());
        assert_eq!(
            mime.message_id(),
            Some(outgoing_message_id(&item.id).as_str())
        );
        let asset = sync.compose_assets(&item.id).unwrap().remove(0);
        assert_ne!(asset.id, image.id);
        let html = mime.body_html(0).unwrap();
        assert!(html.contains("Message body") && html.contains("Signature"));
        assert!(html.contains(&format!("cid:{}@pipit.local", asset.id)));
        assert!(item.draft.html.contains(&format!("/compose/{}", asset.id)));
        assert_eq!(sync.compose_inline(&asset.id).unwrap().1, b"png");
    }
    assert_ne!(outgoing[0].id, outgoing[1].id);
    assert_ne!(outgoing[0].draft.asset_ids, outgoing[1].draft.asset_ids);
    let (first, second) = (&outgoing[0], &outgoing[1]);
    let rejection = CoreError::InvalidInput("fixture rejection".into());
    record_delivery_failure(sync, &second.id, &rejection, false).unwrap();
    sync.retry_outgoing(&second.id).unwrap();
    let edited = sync.edit_outgoing(&second.id).unwrap();
    assert_eq!(edited.to[0].address, "second@example.test");
    sync.delete_draft(&edited.id).unwrap();
    assert_eq!(sync.outbox().unwrap()[0].id, first.id);
    assert_eq!(sync.compose_assets(&first.id).unwrap().len(), 1);
}

#[test]
fn discard_removes_only_the_current_draft_and_retires_its_mirrored_copy() {
    let fixture = Fixture::new();
    let (owner, folder) = fixture.account("generic");
    let sync = &fixture.sync;
    let draft = multi_recipient_draft(&owner);
    let other = multi_recipient_draft(&owner);
    sync.save_draft(&draft, false).unwrap();
    sync.save_draft(&other, true).unwrap();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
            "UPDATE drafts SET remote_folder_id=?2,remote_uidvalidity=10,remote_uid=42 WHERE id=?1",
            params![draft.id, folder],
        )?;
            Ok(())
        })
        .unwrap();
    sync.import_compose_asset(
        &draft.id,
        &owner,
        "draft.txt",
        "text/plain",
        false,
        b"saved",
    )
    .unwrap();
    sync.delete_draft(&draft.id).unwrap();
    assert!(sync.compose_assets(&draft.id).unwrap().is_empty());
    assert_eq!(sync.drafts(Some(&owner)).unwrap()[0].id, other.id);
    fixture
        .database
        .with_connection(|db| {
            let cleanup_uid: u32 =
                db.query_row("SELECT uid FROM draft_cleanup", [], |row| row.get(0))?;
            assert_eq!(cleanup_uid, 42);
            Ok(())
        })
        .unwrap();

    let unsaved = multi_recipient_draft(&owner);
    sync.import_compose_asset(
        &unsaved.id,
        &owner,
        "unsaved.txt",
        "text/plain",
        false,
        b"new",
    )
    .unwrap();
    sync.delete_draft(&unsaved.id).unwrap();
    assert!(sync.compose_assets(&unsaved.id).unwrap().is_empty());
    assert_eq!(sync.drafts(Some(&owner)).unwrap().len(), 1);
}

const DRAFT_SELECT: &str = r#"SELECT "Drafts""#;
const VALIDITY_10: &str = "* 0 EXISTS\r\n* OK [UIDVALIDITY 10] valid\r\n";
const VALIDITY_11: &str = "* 0 EXISTS\r\n* OK [UIDVALIDITY 11] valid\r\n";
const CAPABILITIES: (&str, &str, &str) = (
    "CAPABILITY",
    "* CAPABILITY IMAP4rev1 UIDPLUS\r\n",
    "OK capabilities",
);

async fn draft_imap<T>(
    commands: &[(&str, &str, &str)],
    run: impl AsyncFnOnce(ImapConnection) -> T,
) -> T {
    use crate::{
        discovery::tests::tls_fixture,
        protocol::tests::{connect_fixture, serve_commands},
    };

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tls, acceptor) = tls_fixture();
    let server = async {
        let (stream, _) = listener.accept().await.unwrap();
        serve_commands(acceptor.accept(stream).await.unwrap(), commands).await;
    };
    let client = async { run(connect_fixture(port, tls).await).await };
    tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(server, client)
    })
    .await
    .unwrap()
    .1
}

fn insert_draft_mailbox(fixture: &Fixture, account: &str) {
    fixture.database.with_connection(|db| {
        db.execute(
            "INSERT INTO folders(id,account_id,name,role,uidvalidity) VALUES ('drafts',?1,'Drafts','drafts',10)",
            [account],
        )?;
        db.execute("INSERT INTO draft_mailboxes VALUES (?1,'drafts')", [account])?;
        Ok(())
    }).unwrap();
}

fn header_fetch(index: u32, uid: u32, header: &str) -> String {
    let header = format!("Message-ID: <{header}>\r\n\r\n");
    format!(
        "* {index} FETCH (UID {uid} BODY[HEADER] {{{}}}\r\n{header})\r\n",
        header.len()
    )
}

#[tokio::test]
async fn draft_append_retry_recovers_exact_header_after_lost_confirmation() {
    use crate::{discovery::tests::tls_fixture, protocol::tests::connect_fixture};
    use tokio::io::AsyncReadExt;

    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let account = fixture.sync.accounts.get(&owner).unwrap();
    insert_draft_mailbox(&fixture, &owner);
    let id = Uuid::new_v4().to_string();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO drafts(id,account_id,subject) VALUES (?1,?2,'Unfinished')",
                params![id, owner],
            )?;
            Ok(())
        })
        .unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tls, acceptor) = tls_fixture();
    let server = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(acceptor.accept(stream).await.unwrap());
        let mut line = String::new();
        for (command, result) in [
            ("LOGIN ", ""),
            ("CAPABILITY", CAPABILITIES.1),
            (DRAFT_SELECT, VALIDITY_10),
            ("UID SEARCH HEADER Message-ID ", "* SEARCH\r\n"),
        ] {
            line.clear();
            stream.read_line(&mut line).await.unwrap();
            let (tag, request) = line.split_once(' ').unwrap();
            assert!(request.starts_with(command), "{request}");
            if command.starts_with("UID SEARCH") {
                // The lookup identity is already durable even at the first search.
                let persisted: String = fixture.database.with_connection(|db| {
                    Ok(db.query_row("SELECT message_id FROM draft_mirrors WHERE draft_id=?1 AND uid IS NULL",
                        [&id], |row| row.get(0))?)
                }).unwrap();
                assert!(request.contains(&persisted));
            }
            stream
                .write_all(format!("{result}{tag} OK completed\r\n").as_bytes())
                .await
                .unwrap();
        }
        line.clear();
        stream.read_line(&mut line).await.unwrap();
        let (_, literal) = line
            .split_once(" APPEND \"Drafts\" (\\Draft \\Seen) {")
            .unwrap();
        let size: usize = literal
            .trim_end()
            .strip_suffix('}')
            .unwrap()
            .parse()
            .unwrap();
        stream.write_all(b"+ send the message\r\n").await.unwrap();
        let mut raw = vec![0; size + 2];
        stream.read_exact(&mut raw).await.unwrap();
        let parsed = MessageParser::default().parse(&raw).unwrap();
        assert_eq!(parsed.subject(), Some("Unfinished"));
        parsed.message_id().unwrap().to_owned()
    };
    let client = async {
        let mut connection = connect_fixture(port, tls).await;
        write_draft(
            &fixture.sync,
            &account,
            &mut connection,
            &id,
            1,
            "drafts",
            "Drafts",
        )
        .await
    };
    let (message_id, lost) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(server, client)
    })
    .await
    .unwrap();
    assert!(matches!(lost, Err(CoreError::Network(_))));

    let search = format!(r#"UID SEARCH HEADER Message-ID "<{message_id}>""#);
    let headers = header_fetch(1, 7, &message_id) + &header_fetch(2, 50, "different@example.test");
    let commands = [
        CAPABILITIES,
        (DRAFT_SELECT, VALIDITY_10, "OK selected"),
        (&search, "* SEARCH 7 50\r\n", "OK found"),
        (
            "UID FETCH 7,50 (UID BODY.PEEK[HEADER])",
            &headers,
            "OK fetched",
        ),
    ];
    let outcome = draft_imap(&commands, async |mut connection| {
        write_draft(
            &fixture.sync,
            &account,
            &mut connection,
            &id,
            1,
            "drafts",
            "Drafts",
        )
        .await
    })
    .await
    .unwrap();
    assert!(matches!(outcome, DraftWrite::Linked));
    fixture
        .database
        .with_connection(|db| {
            let linked: (u32, i64, String) = db.query_row(
                "SELECT remote_uid,synced_revision,remote_message_id FROM drafts WHERE id=?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(linked, (7, 1, message_id));
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn retired_uncertain_draft_cleans_only_verified_uid_after_epoch_change() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let account = fixture.sync.accounts.get(&owner).unwrap();
    insert_draft_mailbox(&fixture, &owner);
    let id = Uuid::new_v4().to_string();
    let hidden = fixture.message(&owner, "drafts", "Retired", false);
    let unrelated = fixture.message(&owner, "drafts", "Still here", false);
    let message_id = fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO drafts(id,account_id) VALUES (?1,?2)",
                params![id, owner],
            )?;
            let write = reserve_write(db, &id, &owner, "drafts", 1)?.unwrap();
            db.execute(
                "UPDATE draft_mirrors SET attempts=2,next_attempt_at=unixepoch()+400
            WHERE message_id=?1",
                [&write.message_id],
            )?;
            db.execute(
                "UPDATE messages SET message_id_header=?2 WHERE id=?1",
                params![hidden, write.message_id],
            )?;
            db.execute(
                "UPDATE message_folders SET uidvalidity=11,uid=17 WHERE message_id=?1",
                [&hidden],
            )?;
            Ok(write.message_id)
        })
        .unwrap();
    fixture.sync.delete_draft(&id).unwrap();

    let search = format!(r#"UID SEARCH HEADER Message-ID "<{message_id}>""#);
    let headers = header_fetch(1, 1, "another@example.test") + &header_fetch(2, 17, &message_id);
    let commands = [
        CAPABILITIES,
        (DRAFT_SELECT, VALIDITY_11, "OK selected"),
        (&search, "* SEARCH 1 17\r\n", "OK found"),
        (
            "UID FETCH 1,17 (UID BODY.PEEK[HEADER])",
            &headers,
            "OK fetched",
        ),
        ("UID STORE 17 +FLAGS.SILENT (\\Deleted)", "", "OK stored"),
        ("UID EXPUNGE 17", "* 2 EXPUNGE\r\n", "OK removed"),
        ("UID SEARCH UID 17", "* SEARCH\r\n", "OK confirmed"),
    ];
    draft_imap(&commands, async |connection| {
        run_draft_work(
            &fixture.sync,
            &account,
            &mut Some(connection),
            &mut DraftEffects::default(),
        )
        .await
        .unwrap();
    })
    .await;
    fixture
        .database
        .with_connection(|db| {
            let kept: String = db.query_row(
                "SELECT message_id FROM message_folders WHERE folder_id='drafts'",
                [],
                |row| row.get(0),
            )?;
            assert_eq!(kept, unrelated);
            let retired: (bool, bool, i64) = db.query_row(
                "SELECT retired,cleanup_done,attempts FROM draft_mirrors WHERE message_id=?1",
                [&message_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            assert_eq!(retired, (true, true, 0));
            Ok(())
        })
        .unwrap();
}

#[tokio::test]
async fn invalid_draft_mime_yields_to_the_next_pending_draft() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let account = fixture.sync.accounts.get(&owner).unwrap();
    insert_draft_mailbox(&fixture, &owner);
    let (bad, good) = fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO drafts(id,account_id,attachments_json,updated_at) VALUES
            ('bad',?1,'[\"missing\"]',1),('good',?1,'[]',2)",
                [&owner],
            )?;
            Ok((
                reserve_write(db, "bad", &owner, "drafts", 1)?
                    .unwrap()
                    .message_id,
                reserve_write(db, "good", &owner, "drafts", 1)?
                    .unwrap()
                    .message_id,
            ))
        })
        .unwrap();
    let search_bad = format!(r#"UID SEARCH HEADER Message-ID "<{bad}>""#);
    let search_good = format!(r#"UID SEARCH HEADER Message-ID "<{good}>""#);
    let header = header_fetch(1, 2, &good);
    let commands = [
        CAPABILITIES,
        (DRAFT_SELECT, VALIDITY_10, "OK selected"),
        (&search_bad, "* SEARCH\r\n", "OK found"),
        (DRAFT_SELECT, VALIDITY_10, "OK selected"),
        (&search_good, "* SEARCH 2\r\n", "OK found"),
        ("UID FETCH 2 (UID BODY.PEEK[HEADER])", &header, "OK fetched"),
    ];
    draft_imap(&commands, async |connection| {
        run_draft_work(
            &fixture.sync,
            &account,
            &mut Some(connection),
            &mut DraftEffects::default(),
        )
        .await
        .unwrap();
    })
    .await;
    fixture.database.with_connection(|db| {
        let delayed: bool = db.query_row(
            "SELECT sync_error IS NOT NULL AND sync_retry_at>unixepoch() FROM drafts WHERE id='bad'",
            [], |row| row.get(0),
        )?;
        let linked: i64 = db.query_row("SELECT synced_revision FROM drafts WHERE id='good'",
            [], |row| row.get(0))?;
        assert!(delayed);
        assert_eq!(linked, 1);
        Ok(())
    }).unwrap();
}

#[test]
fn replacement_keeps_the_new_mirror_and_a_late_commit_cannot_restore_a_discarded_draft() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    insert_draft_mailbox(&fixture, &owner);
    let id = Uuid::new_v4().to_string();
    let write = fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO drafts(id,account_id) VALUES (?1,?2)",
                params![id, owner],
            )?;
            for revision in 1..=2 {
                db.execute(
                    "UPDATE drafts SET revision=?2 WHERE id=?1",
                    params![id, revision],
                )?;
                let write = reserve_write(db, &id, &owner, "drafts", revision)?.unwrap();
                assert!(commit_mirror(
                    db,
                    &write,
                    10,
                    &[MirrorMatch {
                        uid: revision as u32,
                        provider_id: None,
                    }]
                )?);
            }
            let retired = db
                .prepare("SELECT retired FROM draft_mirrors ORDER BY revision")?
                .query_map([], |row| row.get::<_, bool>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(retired, [true, false]);
            db.execute("UPDATE drafts SET revision=3 WHERE id=?1", [&id])?;
            Ok(reserve_write(db, &id, &owner, "drafts", 3)?.unwrap())
        })
        .unwrap();
    fixture.sync.delete_draft(&id).unwrap();
    fixture
        .database
        .with_connection(|db| {
            assert!(!commit_mirror(
                db,
                &write,
                10,
                &[MirrorMatch {
                    uid: 3,
                    provider_id: None
                }]
            )?);
            let retired: bool = db.query_row(
                "SELECT retired AND uid=3 FROM draft_mirrors WHERE message_id=?1",
                [&write.message_id],
                |row| row.get(0),
            )?;
            let drafts: i64 = db.query_row("SELECT count(*) FROM drafts", [], |row| row.get(0))?;
            assert!(retired);
            assert_eq!(drafts, 0);
            Ok(())
        })
        .unwrap();
}

#[test]
fn restoring_a_session_retires_its_uncertain_write_and_keeps_revision_history() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    insert_draft_mailbox(&fixture, &owner);
    let id = Uuid::new_v4().to_string();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO drafts(id,account_id,subject,updated_at) VALUES (?1,?2,'original',13)",
                params![id, owner],
            )?;
            Ok(())
        })
        .unwrap();
    let original = fixture.sync.drafts(None).unwrap().remove(0);
    let session = fixture.sync.begin_draft_edit(&original).unwrap();
    let mut current = original.clone();
    current.subject = "autosaved".into();
    fixture
        .sync
        .save_session_draft(&current, &session.session_id, true)
        .unwrap();
    let write = fixture
        .database
        .with_connection(|db| Ok(reserve_write(db, &id, &owner, "drafts", 2)?.unwrap()))
        .unwrap();
    fixture
        .sync
        .discard_draft_edit(&id, &session.session_id)
        .unwrap();
    assert_eq!(fixture.sync.drafts(None).unwrap()[0], original);
    fixture.database.with_connection(|db| {
        assert!(!commit_mirror(db, &write, 11, &[MirrorMatch { uid: 25, provider_id: None }])?);
        let state: (i64, Option<i64>) = db.query_row("SELECT revision,remote_uid FROM drafts WHERE id=?1", [&id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        assert_eq!(state, (3, None));
        let retired: bool = db.query_row("SELECT retired AND uidvalidity=11 AND uid=25 FROM draft_mirrors WHERE message_id=?1", [&write.message_id], |row| row.get(0))?;
        assert!(retired);
        let next = reserve_write(db, &id, &owner, "drafts", 3)?.unwrap();
        assert_ne!(next.message_id, write.message_id);
        Ok(())
    }).unwrap();
}

#[test]
fn undo_send_holds_single_message_and_restores_draft_with_attachments() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let sync = &fixture.sync;
    let mut draft = multi_recipient_draft(&owner);
    draft.send_separately = false;
    draft.to.truncate(1);
    let file = sync
        .import_compose_asset(
            &draft.id,
            &owner,
            "report.pdf",
            "application/pdf",
            false,
            b"pdf",
        )
        .unwrap();
    draft.asset_ids.push(file.id.clone());
    sync.save_draft(&draft, false).unwrap();

    let queued = sync.queue_send_with_hold(&draft, None, 10).unwrap();
    assert_eq!(queued.id, draft.id);
    assert!(queued.hold_until.is_some());
    assert!(sync.drafts(Some(&owner)).unwrap().is_empty());
    let outbox = sync.outbox().unwrap();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].state, "holding");
    assert!(outbox[0].hold_until.is_some());

    let restored = sync.undo_held_send(&queued.id).unwrap();
    assert_eq!(restored.id, draft.id);
    assert_eq!(restored.asset_ids, vec![file.id.clone()]);
    assert!(sync.outbox().unwrap().is_empty());
    assert_eq!(sync.drafts(Some(&owner)).unwrap().len(), 1);
    assert_eq!(sync.compose_assets(&draft.id).unwrap().len(), 1);

    let queued_again = sync.queue_send_with_hold(&restored, None, 15).unwrap();
    sync.send_held_now(&queued_again.id).unwrap();
    let outbox = sync.outbox().unwrap();
    assert_eq!(outbox.len(), 1);
    assert_eq!(outbox[0].state, "queued");
    assert!(outbox[0].hold_until.is_none());
    assert!(sync.undo_held_send(&queued_again.id).is_err());
}

#[test]
fn undo_send_separately_batch_restores_original_draft_and_attachments_atomically() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let sync = &fixture.sync;
    let mut draft = multi_recipient_draft(&owner);
    let image = sync
        .import_compose_asset(&draft.id, &owner, "image.png", "image/png", true, b"png")
        .unwrap();
    let doc = sync
        .import_compose_asset(&draft.id, &owner, "notes.txt", "text/plain", false, b"txt")
        .unwrap();
    draft.asset_ids = vec![image.id.clone(), doc.id.clone()];
    draft.html.push_str(&format!(
        r#"<img src="http://pipit-cid.localhost/compose/{}">"#,
        image.id
    ));
    sync.save_draft(&draft, false).unwrap();

    let queued = sync.queue_send_with_hold(&draft, None, 10).unwrap();
    assert_eq!(queued.id, draft.id);
    assert_eq!(queued.recipient_count, 2);
    assert!(queued.send_separately);
    assert!(queued.hold_until.is_some());
    let outbox = sync.outbox().unwrap();
    assert_eq!(outbox.len(), 2);
    assert!(
        outbox
            .iter()
            .all(|item| item.state == "holding"
                && item.batch_id.as_deref() == Some(draft.id.as_str()))
    );

    let restored = sync.undo_held_send(&draft.id).unwrap();
    assert_eq!(restored.id, draft.id);
    assert!(restored.send_separately);
    assert_eq!(restored.asset_ids, vec![image.id.clone(), doc.id.clone()]);
    assert!(sync.outbox().unwrap().is_empty());
    assert_eq!(sync.drafts(Some(&owner)).unwrap().len(), 1);
    assert_eq!(sync.compose_assets(&draft.id).unwrap().len(), 2);
    assert_eq!(sync.compose_inline(&image.id).unwrap().1, b"png");
}

#[test]
fn recover_outbox_and_quit_helpers_handle_holding_messages() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let sync = &fixture.sync;

    let mut single = multi_recipient_draft(&owner);
    single.send_separately = false;
    single.to.truncate(1);
    sync.save_draft(&single, false).unwrap();
    sync.queue_send_with_hold(&single, None, 10).unwrap();

    let batch = multi_recipient_draft(&owner);
    sync.save_draft(&batch, false).unwrap();
    sync.queue_send_with_hold(&batch, None, 10).unwrap();
    assert_eq!(sync.outbox().unwrap().len(), 3);

    crate::compose::recover_outbox(&fixture.database).unwrap();
    assert!(sync.outbox().unwrap().is_empty());
    assert_eq!(sync.drafts(Some(&owner)).unwrap().len(), 2);

    sync.queue_send_with_hold(&single, None, 10).unwrap();
    sync.queue_send_with_hold(&batch, None, 10).unwrap();
    assert_eq!(sync.revert_all_held_to_drafts().unwrap(), 2);
    assert!(sync.outbox().unwrap().is_empty());

    sync.queue_send_with_hold(&single, None, 10).unwrap();
    assert_eq!(sync.send_all_held_now().unwrap(), 1);
    assert_eq!(sync.outbox().unwrap()[0].state, "queued");
}

#[test]
fn pending_draft_work_tracks_unsynced_drafts_mirrors_and_cleanup() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    assert!(!has_pending_draft_work(&fixture.sync, &owner));
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO drafts(id,account_id,revision,synced_revision) VALUES ('pending',?1,2,1)",
                [&owner],
            )?;
            Ok(())
        })
        .unwrap();
    // A pending draft without a known drafts mailbox is not background work yet.
    assert!(!has_pending_draft_work(&fixture.sync, &owner));
    insert_draft_mailbox(&fixture, &owner);
    assert!(has_pending_draft_work(&fixture.sync, &owner));
    // Conflicts are resolved interactively and never schedule a background write.
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE drafts SET conflict_kind='remote_changed' WHERE id='pending'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(!has_pending_draft_work(&fixture.sync, &owner));
    // Retired mirrors awaiting cleanup and queued cleanups also keep the worker active.
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision,retired)
                 VALUES ('mirror','pending',?1,'drafts',1,1)",
                [&owner],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(has_pending_draft_work(&fixture.sync, &owner));
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE draft_mirrors SET cleanup_done=1 WHERE message_id='mirror'",
                [],
            )?;
            db.execute(
                "INSERT INTO draft_cleanup(account_id,folder_id,uidvalidity,uid) VALUES (?1,'drafts',10,3)",
                [&owner],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(has_pending_draft_work(&fixture.sync, &owner));
    fixture
        .database
        .with_connection(|db| {
            db.execute("DELETE FROM draft_cleanup WHERE account_id=?1", [&owner])?;
            Ok(())
        })
        .unwrap();
    assert!(!has_pending_draft_work(&fixture.sync, &owner));
}

#[tokio::test]
async fn background_delivery_wakes_from_idle_when_held_mail_is_released() {
    let fixture = Fixture::new();
    let (owner, _) = fixture.account("generic");
    let mut draft = multi_recipient_draft(&owner);
    draft.send_separately = false;
    draft.to.truncate(1);
    fixture
        .sync
        .queue_send_with_hold(&draft, None, 200)
        .unwrap();
    assert_eq!(fixture.sync.outbox().unwrap()[0].state, "holding");
    let account = fixture.sync.accounts.get(&owner).unwrap();
    let sync = fixture.sync.clone();
    let worker = tokio::spawn(async move {
        deliver_in_background(&sync, &account).await;
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    fixture.sync.send_held_now(&draft.id).unwrap();
    let picked_up = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = fixture
                .sync
                .outbox()
                .unwrap()
                .first()
                .map(|entry| entry.state.clone());
            if matches!(
                state.as_deref(),
                None | Some("failed") | Some("retry") | Some("uncertain")
            ) {
                break state;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    worker.abort();
    let state = picked_up
        .expect("released held mail should be picked up without waiting for the idle poll");
    assert!(
        matches!(
            state.as_deref(),
            None | Some("failed") | Some("retry") | Some("uncertain")
        ),
        "unexpected outbox state after delivery attempt: {state:?}"
    );
}
