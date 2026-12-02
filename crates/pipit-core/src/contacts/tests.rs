use super::*;
use crate::{
    compose::{ComposeKind, Draft},
    mailbox::MailAddress,
};
use tempfile::TempDir;

mod correspondence;

struct Fixture {
    database: Database,
    directory: TempDir,
}

fn address(email: &str, name: &str) -> MailAddress {
    MailAddress {
        name: name.into(),
        address: email.into(),
    }
}

fn account(db: &Connection, id: &str, email: &str) {
    db.execute(
        "INSERT INTO accounts(id,display_name,email,username,provider,auth_type,
        imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
        VALUES (?1,?1,?2,?2,'generic','password','imap.example.test',993,'tls','smtp.example.test',465,'tls')",
        params![id, email],
    ).unwrap();
    for role in ["inbox", "sent", "drafts", "archive", "all", "custom"] {
        db.execute(
            "INSERT INTO folders(id,account_id,name,role) VALUES (?1,?2,?3,?4)",
            params![
                format!("{id}-{role}"),
                id,
                role,
                (role != "custom").then_some(role)
            ],
        )
        .unwrap();
    }
}

fn cache(
    db: &Connection,
    account: &str,
    role: &str,
    sender: MailAddress,
    recipients: [Vec<MailAddress>; 3],
) -> String {
    let id = Uuid::new_v4().to_string();
    db.execute(
        "INSERT INTO messages(id,account_id,subject,sender_name,sender_address,to_json,cc_json,bcc_json,date)
        VALUES (?1,?2,'Shared subject',?3,?4,?5,?6,?7,unixepoch())",
        params![id, account, sender.name, sender.address, serde_json::to_string(&recipients[0]).unwrap(),
            serde_json::to_string(&recipients[1]).unwrap(), serde_json::to_string(&recipients[2]).unwrap()],
    ).unwrap();
    let folder = format!("{account}-{role}");
    db.execute(
        "INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity)
        VALUES (?1,?2,(SELECT COALESCE(MAX(uid),0)+1 FROM message_folders WHERE folder_id=?2),1)",
        params![id, folder],
    )
    .unwrap();
    id
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let database = Database::open(directory.path().join("mail.db")).unwrap();
        database
            .with_connection(|db| {
                account(db, "a", "Me@Example.test");
                account(db, "b", "Other@Example.test");
                Ok(())
            })
            .unwrap();
        Self {
            database,
            directory,
        }
    }

    fn cache(
        &self,
        account: &str,
        role: &str,
        sender: MailAddress,
        recipients: [Vec<MailAddress>; 3],
    ) -> String {
        self.database
            .with_connection(|db| Ok(cache(db, account, role, sender, recipients)))
            .unwrap()
    }

    fn receive(&self, account: &str, peer: &str, name: &str) -> String {
        self.cache(account, "inbox", address(peer, name), Default::default())
    }

    fn observe(&self, id: &str) -> usize {
        self.database
            .with_connection(|db| {
                let transaction = db.transaction()?;
                record_message(&transaction, id)?;
                let created = reconcile_in(&transaction, 100)?;
                transaction.commit()?;
                Ok(created)
            })
            .unwrap()
    }

    fn send(&self, account: &str, peer: &str) -> String {
        let own = if account == "a" {
            "me@example.test"
        } else {
            "other@example.test"
        };
        self.cache(
            account,
            "sent",
            address(own, "Me"),
            [vec![address(peer, "Recipient label")], vec![], vec![]],
        )
    }
}

#[test]
fn two_way_correspondence_matches_in_both_orders_and_uses_the_incoming_name() {
    for incoming_first in [true, false] {
        let fixture = Fixture::new();
        let incoming = fixture.receive("a", " Alice@Example.test ", "林同学");
        let sent = fixture.send("a", "alice@example.test");
        let (first, second) = if incoming_first {
            (&incoming, &sent)
        } else {
            (&sent, &incoming)
        };
        assert_eq!(fixture.observe(first), 0);
        assert!(find(&fixture.database, "alice@example.test")
            .unwrap()
            .is_none());
        assert_eq!(fixture.observe(second), 1);
        let contact = find(&fixture.database, " ALICE@example.TEST ")
            .unwrap()
            .unwrap();
        assert_eq!(contact.email, "Alice@Example.test");
        assert_eq!(contact.display_name, "林同学");
        assert_eq!(fixture.observe(&incoming), 0);
        assert_eq!(fixture.observe(&sent), 0);
        assert_eq!(
            search(&fixture.database, &ContactQuery::default())
                .unwrap()
                .total,
            1
        );
    }
}

#[test]
fn one_way_mail_and_directions_from_different_accounts_do_not_create_contacts() {
    let fixture = Fixture::new();
    fixture.observe(&fixture.receive("a", "incoming@example.test", "Incoming only"));
    fixture.observe(&fixture.send("a", "outgoing@example.test"));
    fixture.observe(&fixture.receive("a", "shared@example.test", "Shared"));
    fixture.observe(&fixture.send("b", "SHARED@example.test"));
    assert_eq!(
        search(&fixture.database, &ContactQuery::default())
            .unwrap()
            .total,
        0
    );
    fixture.observe(&fixture.receive("b", "shared@example.test", "Shared from B"));
    assert_eq!(
        search(&fixture.database, &ContactQuery::default())
            .unwrap()
            .total,
        1
    );
}

#[test]
fn folder_provenance_identity_and_draft_flags_classify_envelopes() {
    let cases = [
        ("inbox", "peer@example.test", false, false, true, false),
        ("custom", "peer@example.test", true, false, true, false),
        ("archive", "peer@example.test", true, false, true, false),
        ("all", "peer@example.test", true, false, true, false),
        ("custom", "peer@example.test", false, false, false, false),
        ("sent", "me@example.test", false, false, false, true),
        ("sent", "peer@example.test", true, false, false, false),
        ("all", "me@example.test", false, false, false, false),
        ("inbox", "other@example.test", true, false, false, false),
        ("drafts", "peer@example.test", true, false, false, false),
        ("custom", "peer@example.test", true, true, false, false),
        ("inbox", "invalid address", true, false, false, false),
    ];
    for (role, sender, addressed_to_me, draft, received, sent) in cases {
        let fixture = Fixture::new();
        let recipient = if addressed_to_me {
            " ME@example.TEST "
        } else {
            "peer@example.test"
        };
        let id = fixture.cache(
            "a",
            role,
            address(sender, "Name"),
            [vec![], vec![address(recipient, "")], vec![]],
        );
        if draft {
            fixture.database.with_connection(|db| {
                db.execute("UPDATE message_folders SET flags_json='[\"\\\\Draft\"]' WHERE message_id=?1", [&id])?;
                Ok(())
            }).unwrap();
        }
        fixture.observe(&id);
        let flags = fixture.database.with_connection(|db| {
            Ok(db.query_row("SELECT received,sent FROM contact_correspondence WHERE account_id='a' AND email_key='peer@example.test'",
                [], |row| Ok((row.get::<_, bool>(0)?, row.get::<_, bool>(1)?))).optional()?.unwrap_or_default())
        }).unwrap();
        assert_eq!(
            flags,
            (received, sent),
            "role={role} sender={sender} draft={draft}"
        );
        assert_eq!(
            message_sender(&fixture.database, &id).unwrap().is_some(),
            received
        );
    }
}

#[test]
fn evidence_survives_a_folder_move_and_excludes_all_configured_account_addresses() {
    let fixture = Fixture::new();
    let incoming = fixture.receive("a", "peer@example.test", "Peer");
    fixture.observe(&incoming);
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE message_folders SET folder_id='a-archive' WHERE message_id=?1",
                [&incoming],
            )?;
            Ok(())
        })
        .unwrap();
    fixture.observe(&incoming);
    fixture.observe(&fixture.send("a", "peer@example.test"));
    fixture.observe(&fixture.receive("a", "OTHER@example.test", "My other account"));
    fixture.observe(&fixture.send("a", "other@example.test"));
    assert_eq!(
        search(&fixture.database, &ContactQuery::default())
            .unwrap()
            .total,
        1
    );
    assert!(find(&fixture.database, "other@example.test")
        .unwrap()
        .is_none());
    fixture
        .database
        .with_connection(|db| {
            db.execute("DELETE FROM accounts WHERE id='a'", [])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(
        search(&fixture.database, &ContactQuery::default())
            .unwrap()
            .total,
        1
    );
}

#[test]
fn offline_sender_saves_follow_the_selected_message_and_persist_after_restart() {
    let fixture = Fixture::new();
    let first = fixture.receive("a", "alice@example.test", "Alice");
    let second = fixture.receive("a", "bob@example.test", "Bob");
    assert_eq!(
        message_sender(&fixture.database, &first)
            .unwrap()
            .unwrap()
            .display_name,
        "Alice"
    );
    assert_eq!(
        message_sender(&fixture.database, &second)
            .unwrap()
            .unwrap()
            .email,
        "bob@example.test"
    );
    let saved = save_message_sender(&fixture.database, &second, " 鲍同学 ").unwrap();
    assert_eq!(saved.display_name, "鲍同学");
    assert!(find(&fixture.database, "alice@example.test")
        .unwrap()
        .is_none());
    assert_eq!(
        message_sender(&fixture.database, &second)
            .unwrap()
            .unwrap()
            .contact,
        Some(saved.clone())
    );
    let own = fixture.receive("a", "me@example.test", "Me");
    assert!(save_message_sender(&fixture.database, &own, "Me").is_err());
    let path = fixture.directory.path().join("mail.db");
    drop(fixture.database);
    let reopened = Database::open(path).unwrap();
    let page = search(
        &reopened,
        &ContactQuery {
            query: "鲍".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(page.contacts, vec![saved]);
}

#[test]
fn search_deduplicates_case_preserves_spelling_and_keeps_aliases_distinct() {
    let fixture = Fixture::new();
    let saved = save(&fixture.database, " Alice@Example.test ", " Alice ").unwrap();
    assert_eq!(
        save(&fixture.database, "alice@example.TEST", "Overwrite").unwrap(),
        saved
    );
    save(&fixture.database, "alice+work@example.test", "Work").unwrap();
    save(&fixture.database, "percent@example.test", "100% 联系人").unwrap();
    let page = search(
        &fixture.database,
        &ContactQuery {
            query: " ALICE ".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(page.total, 2);
    assert!(page
        .contacts
        .iter()
        .any(|contact| contact.email == "Alice@Example.test"));
    assert_eq!(
        search(
            &fixture.database,
            &ContactQuery {
                query: "%".into(),
                ..Default::default()
            }
        )
        .unwrap()
        .total,
        1
    );
    let first = search(
        &fixture.database,
        &ContactQuery {
            limit: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let next = search(
        &fixture.database,
        &ContactQuery {
            offset: 1,
            limit: 1,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(first.total, 3);
    assert_ne!(first.contacts[0].id, next.contacts[0].id);
    let excluded = search(
        &fixture.database,
        &ContactQuery {
            query: "alice".into(),
            exclude: vec![" ALICE@example.test ".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(excluded.total, 1);
    assert_eq!(excluded.contacts[0].email, "alice+work@example.test");
    for email in [
        "",
        "not an email",
        "Alice <alice@example.test>",
        "alice\n@example.test",
    ] {
        assert!(save(&fixture.database, email, "Name").is_err());
    }
    assert!(rename(&fixture.database, &saved.id, &"字".repeat(201)).is_err());
    assert!(rename(&fixture.database, &saved.id, "A\nB").is_err());
    assert_eq!(get(&fixture.database, &saved.id).unwrap(), saved);
}

#[test]
fn unicode_display_names_are_searchable_after_saves_edits_and_automatic_creation() {
    let fixture = Fixture::new();
    let contact = save(&fixture.database, "elise@example.test", "ÉLISE").unwrap();
    for query in ["ÉLISE", "élise", "Éli"] {
        assert_eq!(
            search(
                &fixture.database,
                &ContactQuery {
                    query: query.into(),
                    ..Default::default()
                }
            )
            .unwrap()
            .contacts,
            vec![contact.clone()]
        );
    }
    let edited = rename(&fixture.database, &contact.id, "İpek").unwrap();
    assert_eq!(
        search(
            &fixture.database,
            &ContactQuery {
                query: "İpek".into(),
                ..Default::default()
            }
        )
        .unwrap()
        .contacts,
        vec![edited]
    );
    fixture.observe(&fixture.receive("a", "automatic@example.test", "Álvaro"));
    fixture.observe(&fixture.send("a", "automatic@example.test"));
    assert_eq!(
        search(
            &fixture.database,
            &ContactQuery {
                query: "álvaro".into(),
                ..Default::default()
            }
        )
        .unwrap()
        .total,
        1
    );
}

#[test]
fn edited_names_and_explicit_removals_survive_repeated_observations_until_restored() {
    let fixture = Fixture::new();
    let incoming = fixture.receive("a", "alice@example.test", "Observed name");
    let sent = fixture.send("a", "ALICE@example.test");
    fixture.observe(&incoming);
    fixture.observe(&sent);
    let contact = find(&fixture.database, "alice@example.test")
        .unwrap()
        .unwrap();
    let edited = rename(&fixture.database, &contact.id, "我的备注").unwrap();
    for _ in 0..3 {
        fixture.observe(&incoming);
        fixture.observe(&sent);
    }
    assert_eq!(
        save_message_sender(&fixture.database, &incoming, "Another name").unwrap(),
        edited
    );
    remove(&fixture.database, &contact.id).unwrap();
    let newer = fixture.receive("a", "Alice@example.test", "New observed name");
    fixture.observe(&newer);
    fixture.observe(&sent);
    fixture.database.with_connection(|db| {
        db.execute("UPDATE contact_history SET message_cursor=0,message_through=(SELECT MAX(rowid) FROM messages),complete=0", [])?;
        Ok(())
    }).unwrap();
    assert_eq!(
        process_history(&fixture.database, 100)
            .unwrap()
            .contacts_added,
        0
    );
    assert_eq!(
        search(&fixture.database, &ContactQuery::default())
            .unwrap()
            .total,
        0
    );
    let restored = save_message_sender(&fixture.database, &newer, "重新保存").unwrap();
    assert_eq!(restored.display_name, "重新保存");
    assert_eq!(
        search(&fixture.database, &ContactQuery::default())
            .unwrap()
            .total,
        1
    );
    assert_eq!(reconcile(&fixture.database, 100).unwrap(), 0);
    assert_eq!(
        find(&fixture.database, "alice@example.test").unwrap(),
        Some(restored)
    );
}

#[test]
fn removal_and_restoration_roll_back_together_when_a_write_fails() {
    let fixture = Fixture::new();
    let contact = save(&fixture.database, "alice@example.test", "Alice").unwrap();
    fixture.database.with_connection(|db| {
        db.execute_batch("CREATE TRIGGER fail_removal BEFORE DELETE ON contacts BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;")?;
        Ok(())
    }).unwrap();
    assert!(remove(&fixture.database, &contact.id).is_err());
    assert_eq!(
        find(&fixture.database, &contact.email).unwrap(),
        Some(contact.clone())
    );
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                db.query_row("SELECT COUNT(*) FROM contact_removals", [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
            db.execute_batch("DROP TRIGGER fail_removal")?;
            Ok(())
        })
        .unwrap();
    remove(&fixture.database, &contact.id).unwrap();
    fixture.database.with_connection(|db| {
        db.execute_batch("CREATE TRIGGER fail_restoration BEFORE INSERT ON contacts BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;")?;
        Ok(())
    }).unwrap();
    assert!(save(&fixture.database, &contact.email, "Restored").is_err());
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                db.query_row("SELECT COUNT(*) FROM contact_removals", [], |row| row
                    .get::<_, i64>(0))?,
                1
            );
            db.execute_batch("DROP TRIGGER fail_restoration")?;
            Ok(())
        })
        .unwrap();
    assert!(find(&fixture.database, &contact.email).unwrap().is_none());
    assert_eq!(
        save(&fixture.database, &contact.email, "Restored")
            .unwrap()
            .display_name,
        "Restored"
    );
}

fn cached_outbox(db: &Connection, recipients: [Vec<MailAddress>; 3], accepted: bool, state: &str) {
    let id = Uuid::new_v4().to_string();
    let draft = Draft {
        id: id.clone(),
        account_id: "a".into(),
        subject: "Cached outgoing".into(),
        to: recipients[0].clone(),
        cc: recipients[1].clone(),
        bcc: recipients[2].clone(),
        html: "<p>Cached</p>".into(),
        asset_ids: vec![],
        in_reply_to: None,
        references: vec![],
        signature_id: None,
        sender: None,
        signature_automatic: None,
        recipient_input: Default::default(),
        send_separately: false,
        signature_html: String::new(),
        kind: ComposeKind::New,
        updated_at: 0,
    };
    db.execute(
        "INSERT OR IGNORE INTO eml_blobs(path) VALUES ('synthetic.eml')",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO outbox(id,account_id,draft_json,eml_path,state,smtp_accepted) VALUES (?1,'a',?2,'synthetic.eml',?3,?4)",
        params![id, serde_json::to_string(&draft).unwrap(), state, accepted]).unwrap();
}

#[test]
fn upgrade_history_is_bounded_resumable_and_uses_only_accepted_outbox_work() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("legacy.db");
    let legacy = Connection::open(&path).unwrap();
    legacy
        .execute_batch(
            "PRAGMA foreign_keys=ON; CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY);",
        )
        .unwrap();
    let migrations = [
        include_str!("../../migrations/001_initial.sql"),
        include_str!("../../migrations/002_search_queue.sql"),
        include_str!("../../migrations/003_mail_sync.sql"),
        include_str!("../../migrations/004_composition.sql"),
        include_str!("../../migrations/005_folder_management.sql"),
        include_str!("../../migrations/006_account_avatars.sql"),
    ];
    for (index, migration) in migrations.iter().enumerate() {
        legacy.execute_batch(migration).unwrap();
        legacy
            .execute(
                "INSERT INTO schema_migrations(version) VALUES (?1)",
                [(index + 1) as i64],
            )
            .unwrap();
    }
    account(&legacy, "a", "me@example.test");
    let alice = cache(
        &legacy,
        "a",
        "inbox",
        address("Alice@example.test", "Alice"),
        Default::default(),
    );
    cache(
        &legacy,
        "a",
        "sent",
        address("ME@example.test", "Me"),
        [vec![address("alice@example.test", "")], vec![], vec![]],
    );
    legacy.execute("INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES (?1,'a-archive',1,1)", [&alice]).unwrap();
    cache(
        &legacy,
        "a",
        "sent",
        address("me@example.test", "Me"),
        [vec![address("one-way@example.test", "")], vec![], vec![]],
    );
    for peer in [
        "to@example.test",
        "cc@example.test",
        "bcc@example.test",
        "queued@example.test",
        "failed@example.test",
        "uncertain@example.test",
    ] {
        cache(
            &legacy,
            "a",
            "inbox",
            address(peer, "Cached sender"),
            Default::default(),
        );
    }
    cached_outbox(
        &legacy,
        [
            vec![address("to@example.test", "")],
            vec![address("cc@example.test", "")],
            vec![address("bcc@example.test", "")],
        ],
        true,
        "retry",
    );
    for (peer, state) in [
        ("queued@example.test", "queued"),
        ("failed@example.test", "failed"),
        ("uncertain@example.test", "uncertain"),
    ] {
        cached_outbox(
            &legacy,
            [vec![address(peer, "")], vec![], vec![]],
            false,
            state,
        );
    }
    drop(legacy);
    let database = Database::open(&path).unwrap();
    let first = process_history(&database, 2).unwrap();
    assert_eq!(first.processed, 2);
    assert!(!first.complete);
    let automatic = find(&database, "alice@example.test").unwrap().unwrap();
    remove(&database, &automatic.id).unwrap();
    drop(database);
    let database = Database::open(&path).unwrap();
    let mut complete = false;
    for _ in 0..20 {
        let progress = process_history(&database, 2).unwrap();
        assert!(progress.processed <= 2);
        assert!(progress.contacts_added <= 2);
        if progress.complete {
            complete = true;
            break;
        }
    }
    assert!(complete);
    assert!(find(&database, "alice@example.test").unwrap().is_none());
    assert_eq!(
        search(&database, &ContactQuery::default()).unwrap().total,
        3
    );
    for peer in ["to@example.test", "cc@example.test", "bcc@example.test"] {
        assert_eq!(
            find(&database, peer).unwrap().unwrap().display_name,
            "Cached sender"
        );
    }
    for peer in [
        "one-way@example.test",
        "queued@example.test",
        "failed@example.test",
        "uncertain@example.test",
    ] {
        assert!(find(&database, peer).unwrap().is_none());
    }
    let replay = process_history(&database, 100).unwrap();
    assert!(replay.complete);
    assert_eq!(replay.processed, 0);
    assert_eq!(replay.contacts_added, 0);
    save_message_sender(&database, &alice, "Restored Alice").unwrap();
    assert_eq!(
        search(&database, &ContactQuery::default()).unwrap().total,
        4
    );
}

#[test]
fn incremental_observations_can_run_between_history_batches_without_duplicates() {
    let fixture = Fixture::new();
    let incoming = fixture.receive("a", "peer@example.test", "Peer");
    fixture.database.with_connection(|db| {
        db.execute("UPDATE contact_history SET message_through=(SELECT MAX(rowid) FROM messages),complete=0", [])?;
        Ok(())
    }).unwrap();
    process_history(&fixture.database, 1).unwrap();
    fixture.observe(&fixture.send("a", "PEER@example.test"));
    fixture.observe(&incoming);
    process_history(&fixture.database, 1).unwrap();
    assert_eq!(
        search(&fixture.database, &ContactQuery::default())
            .unwrap()
            .total,
        1
    );
}
