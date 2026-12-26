use super::correspondence::{self as index, directory, history, DirectoryQuery, SortField};
use super::*;
use crate::{mailbox::MailAddress, recipient_evidence::Evidence};
use tempfile::TempDir;
use uuid::Uuid;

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
    for role in [
        "inbox", "sent", "drafts", "archive", "all", "custom", "junk", "trash",
    ] {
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

    fn observe(&self, id: &str) {
        self.database
            .with_connection(|db| index::record(db, id))
            .unwrap();
    }

    fn dated(&self, owner: &str, email: &str, name: &str, date: i64) -> String {
        let id = self.receive(owner, email, name);
        self.database
            .with_connection(|db| {
                db.execute("UPDATE messages SET date=?2 WHERE id=?1", params![id, date])?;
                Ok(())
            })
            .unwrap();
        self.observe(&id);
        id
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

fn recognized(database: &Database) -> index::DirectoryPage {
    directory(
        database,
        &DirectoryQuery {
            source: ContactSource::Mail,
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn first_envelope_is_searchable_and_current_sources_choose_the_name_and_date() {
    let fixture = Fixture::new();
    let db = &fixture.database;
    let peer = "alice@example.test";
    let newest_named = fixture.dated("b", "\t Alice@Example.test \t", " ÉLISE ", 300);
    let page = directory(
        db,
        &DirectoryQuery {
            query: "élise".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.contacts[0].contact.id, peer);
    assert_eq!(page.contacts[0].contact.email, "Alice@Example.test");
    let older = fixture.dated("a", peer, "Older", 100);
    fixture.dated("a", peer, "", 400);
    fixture.dated("a", "second@example.test", "", 200);

    db.with_connection(|db| {
        db.execute("INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES (?1,'b-all',1,1)", [&newest_named])?;
        Ok(())
    }).unwrap();
    let row = history(db, peer).unwrap().contact;
    assert_eq!(
        (
            row.contact.display_name.as_str(),
            row.created_at,
            row.received_count
        ),
        ("ÉLISE", 100, 3)
    );
    let added = directory(
        db,
        &DirectoryQuery {
            source: ContactSource::Mail,
            sort: SortField::Added,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(added.contacts[0].created_at, 200);
    assert_eq!(added.contacts[1].created_at, 100);

    db.with_connection(|db| {
        db.execute(
            "UPDATE messages SET move_from='b-inbox',move_to='b-trash' WHERE id=?1",
            [&newest_named],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(get(db, peer).unwrap().display_name, "Older");
    db.with_connection(|db| {
        db.execute("DELETE FROM messages WHERE id=?1", [&older])?;
        Ok(())
    })
    .unwrap();
    let row = history(db, peer).unwrap().contact;
    assert_eq!(
        (row.contact.display_name.as_str(), row.created_at),
        ("", 400)
    );
    db.with_connection(|db| {
        db.execute(
            "UPDATE messages SET is_deleted=1 WHERE account_id='a' AND sender_address=?1",
            [peer],
        )?;
        Ok(())
    })
    .unwrap();
    assert!(find(db, peer).unwrap().is_none());
    assert!(suggest(
        db,
        &SuggestionQuery {
            query: peer.into(),
            include_mail: true,
            ..Default::default()
        }
    )
    .unwrap()
    .mail
    .is_empty());
    db.with_connection(|db| {
        db.execute(
            "UPDATE messages SET move_from=NULL,move_to=NULL WHERE id=?1",
            [&newest_named],
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(get(db, peer).unwrap().display_name, "ÉLISE");
}

#[test]
fn normal_external_senders_use_folder_and_identity_evidence() {
    let fixture = Fixture::new();
    let db = &fixture.database;
    crate::aliases::save(
        db,
        crate::aliases::AccountAlias {
            id: String::new(),
            account_id: "a".into(),
            email: "alias@example.test".into(),
            display_name: String::new(),
            send_enabled: true,
        },
    )
    .unwrap();
    for (role, sender, recipient, draft, expected) in [
        (
            "inbox",
            "peer1@example.test",
            "other-recipient@example.test",
            false,
            true,
        ),
        (
            "custom",
            "peer2@example.test",
            "alias@example.test",
            false,
            true,
        ),
        (
            "archive",
            "peer3@example.test",
            "me@example.test",
            false,
            true,
        ),
        ("all", "peer4@example.test", "me@example.test", false, true),
        (
            "custom",
            "peer5@example.test",
            "unrelated@example.test",
            false,
            false,
        ),
        (
            "sent",
            "peer6@example.test",
            "me@example.test",
            false,
            false,
        ),
        (
            "trash",
            "peer7@example.test",
            "me@example.test",
            false,
            false,
        ),
        (
            "junk",
            "peer8@example.test",
            "me@example.test",
            false,
            false,
        ),
        (
            "drafts",
            "peer9@example.test",
            "me@example.test",
            false,
            false,
        ),
        (
            "inbox",
            "peer10@example.test",
            "me@example.test",
            true,
            false,
        ),
        (
            "inbox",
            "other@example.test",
            "me@example.test",
            false,
            false,
        ),
        (
            "inbox",
            "alias@example.test",
            "me@example.test",
            false,
            false,
        ),
        ("inbox", "invalid address", "me@example.test", false, false),
    ] {
        let id = fixture.cache(
            "a",
            role,
            address(sender, "Name"),
            [vec![], vec![address(recipient, "")], vec![]],
        );
        if draft {
            db.with_connection(|db| {
                db.execute(
                    "UPDATE message_folders SET flags_json=?2 WHERE message_id=?1",
                    params![id, serde_json::json!(["\\Draft"]).to_string()],
                )?;
                Ok(())
            })
            .unwrap();
        }
        fixture.observe(&id);
        assert_eq!(
            message_sender(db, &id).unwrap().is_some(),
            expected,
            "{role}: {sender}"
        );
    }
    fixture.observe(&fixture.send("a", "outgoing-only@example.test"));
    assert_eq!(recognized(db).total, 4);
    assert!(find(db, "other-recipient@example.test").unwrap().is_none());
    assert!(find(db, "outgoing-only@example.test").unwrap().is_none());

    let alias = crate::aliases::save(
        db,
        crate::aliases::AccountAlias {
            id: String::new(),
            account_id: "b".into(),
            email: "peer1@example.test".into(),
            display_name: String::new(),
            send_enabled: false,
        },
    )
    .unwrap();
    assert!(find(db, "peer1@example.test").unwrap().is_none());
    crate::aliases::delete(db, "b", &alias.id).unwrap();
    assert!(find(db, "peer1@example.test").unwrap().is_some());
}

#[test]
fn save_cancel_hide_and_reader_restore_share_the_address_and_respect_stale_actions() {
    let fixture = Fixture::new();
    let db = &fixture.database;
    let peer = "bob@example.test";
    let first = fixture.dated("a", peer, "Bob from envelope", 100);
    let recognized = get(db, peer).unwrap();
    let saved = save_recognized(db, &recognized.id, " Bob saved ").unwrap();
    assert_eq!(saved.id, recognized.id);
    assert_eq!(saved.display_name, "Bob saved");
    assert!(hide(db, peer).is_err());
    assert!(save_recognized(db, peer, "Stale").is_err());
    assert_eq!(get(db, peer).unwrap(), saved);
    assert_eq!(
        message_sender(db, &first).unwrap().unwrap().contact,
        Some(saved)
    );
    assert_eq!(rename(db, peer, "Edited").unwrap().display_name, "Edited");
    let inbound = fixture.dated("b", peer, "Latest", 200);
    assert_eq!(get(db, peer).unwrap().display_name, "Edited");
    index::set_starred(db, peer, true).unwrap();
    cancel_save(db, peer).unwrap();
    assert_eq!(get(db, peer).unwrap().display_name, "Latest");
    assert!(rename(db, peer, "Stale").is_err());
    assert!(index::set_starred(db, peer, true).is_err());
    hide(db, peer).unwrap();
    let later = fixture.dated("b", peer, "After hide", 300);
    db.with_connection(|db| {
        assert!(index::record_with_contact_star(db, &later)?.is_none());
        let star = |id: &str| {
            db.query_row("SELECT is_starred FROM messages WHERE id=?1", [id], |row| {
                row.get::<_, bool>(0)
            })
        };
        assert!(star(&first)?);
        assert!(!star(&later)?);
        Ok(())
    })
    .unwrap();
    assert!(find(db, peer).unwrap().is_none());
    assert!(message_sender(db, &first)
        .unwrap()
        .unwrap()
        .contact
        .is_none());
    assert_eq!(
        message_sender(db, &inbound).unwrap().unwrap().display_name,
        "Latest"
    );
    assert!(suggest(
        db,
        &SuggestionQuery {
            query: "bob".into(),
            include_mail: true,
            ..Default::default()
        }
    )
    .unwrap()
    .mail
    .is_empty());

    let path = fixture.directory.path().join("mail.db");
    drop(fixture.database);
    let db = Database::open(path).unwrap();
    assert!(find(&db, peer).unwrap().is_none());
    let saved = save_message_sender(&db, &inbound, " Restored ").unwrap();
    assert_eq!(
        (saved.id.as_str(), saved.display_name.as_str(), saved.source),
        (peer, "Restored", ContactSource::Saved)
    );
    assert!(!history(&db, peer).unwrap().contact.is_starred);
    cancel_save(&db, peer).unwrap();
    assert_eq!(get(&db, peer).unwrap().display_name, "After hide");

    let saved = save(&db, "alone@example.test", "").unwrap();
    cancel_save(&db, &saved.id).unwrap();
    assert!(find(&db, &saved.id).unwrap().is_none());
}

#[test]
fn save_and_hidden_state_roll_back_together() {
    let fixture = Fixture::new();
    let db = &fixture.database;
    let peer = "hidden@example.test";
    let id = fixture.dated("a", peer, "Hidden", 10);
    hide(db, peer).unwrap();
    db.with_connection(|db| {
        db.execute_batch("CREATE TRIGGER fail_save BEFORE INSERT ON contacts BEGIN SELECT RAISE(ABORT,'test'); END;")?;
        Ok(())
    }).unwrap();
    assert!(save_message_sender(db, &id, "Name").is_err());
    assert!(find(db, peer).unwrap().is_none());
    assert_eq!(recognized(db).total, 0);
}

#[test]
fn suggestions_match_both_sources_with_independent_limits_and_normalized_exclusions() {
    let fixture = Fixture::new();
    let db = &fixture.database;
    for index in 0..12 {
        fixture.dated("a", &format!("mail{index}@example.test"), "áLVARO", 300);
        save(db, &format!("saved{index}@example.test"), "Álvaro").unwrap();
    }
    fixture.dated("b", "saved0@example.test", "Original only", 400);
    assert_eq!(
        save(db, " SAVED0@EXAMPLE.TEST ", "Ignored")
            .unwrap()
            .display_name,
        "Álvaro"
    );
    assert!(save(db, "Alice <alice@example.test>", "Name").is_err());
    assert!(rename(db, "saved0@example.test", &"字".repeat(201)).is_err());

    let mut request = SuggestionQuery {
        query: "ÁLv".into(),
        exclude: vec![
            " SAVED0@EXAMPLE.TEST ".into(),
            " MAIL0@example.TEST ".into(),
        ],
        ..Default::default()
    };
    let off = suggest(db, &request).unwrap();
    assert_eq!(off.saved.len(), 8);
    assert!(off.mail.is_empty());
    request.include_mail = true;
    let on = suggest(db, &request).unwrap();
    assert_eq!((on.saved.len(), on.mail.len()), (4, 4));
    assert!(on.saved.iter().chain(&on.mail).all(|contact| ![
        "saved0@example.test",
        "mail0@example.test"
    ]
    .contains(&contact.id.as_str())));
    request.exclude.clear();
    request.query = "Original only".into();
    let shadowed = suggest(db, &request).unwrap();
    assert!(shadowed.saved.is_empty() && shadowed.mail.is_empty());
    request.query = "mail11".into();
    let auto_only = suggest(db, &request).unwrap();
    assert!(auto_only.saved.is_empty());
    assert_eq!(auto_only.mail[0].id, "mail11@example.test");

    let mixed = directory(
        db,
        &DirectoryQuery {
            query: "álvaro".into(),
            limit: Some(3),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!((mixed.total, mixed.contacts.len()), (24, 3));
}

#[test]
fn an_inbox_move_keeps_proven_direction_even_without_visible_recipients() {
    let fixture = Fixture::new();
    let db = &fixture.database;
    let id = fixture.dated("a", "peer@example.test", "Peer", 100);
    db.with_connection(|db| {
        db.execute(
            "UPDATE message_folders SET folder_id='a-archive' WHERE message_id=?1",
            [&id],
        )?;
        let mut evidence = Evidence::default();
        evidence.headers(b"Delivered-To: me@example.test\r\n\r\n");
        evidence.store(db, &id)?;
        index::record(db, &id)?;
        Ok(())
    })
    .unwrap();
    assert!(message_sender(db, &id).unwrap().is_some());
    assert_eq!(recognized(db).contacts[0].received_count, 1);
}

#[tokio::test]
async fn background_index_wakes_for_work_scheduled_during_backfill() {
    use crate::{
        accounts::Accounts, blobs::BlobStore, config::DataPaths, events::CoreEvent,
        secrets::MemorySecretStore, sync::MailSync,
    };
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, OnceLock, Weak,
    };

    let directory = tempfile::tempdir().unwrap();
    let paths = DataPaths::initialize(directory.path()).unwrap();
    let database = Arc::new(Database::open(&paths.database).unwrap());
    let blobs = BlobStore::new(paths, database.clone());
    let accounts = Arc::new(
        Accounts::new(
            database.clone(),
            blobs.clone(),
            Arc::new(MemorySecretStore::default()),
        )
        .unwrap(),
    );
    let slot: Arc<OnceLock<Weak<MailSync>>> = Arc::new(OnceLock::new());
    let emissions = Arc::new(AtomicUsize::new(0));
    let second_emission = Arc::new(tokio::sync::Notify::new());
    let sync = {
        let slot = slot.clone();
        let emissions = emissions.clone();
        let second_emission = second_emission.clone();
        MailSync::new(database.clone(), blobs, accounts, move |event| {
            if !matches!(event, CoreEvent::ContactsChanged) {
                return;
            }
            if emissions.fetch_add(1, Ordering::SeqCst) > 0 {
                second_emission.notify_one();
                return;
            }
            // Schedule another batch and broadcast while the worker is between batches,
            // before it first polls the `notified` future created for this iteration.
            let Some(sync) = slot.get().and_then(Weak::upgrade) else {
                return;
            };
            sync.database
                .with_connection(|db| super::correspondence::schedule_backfill(db))
                .unwrap();
            sync.wake_contacts();
        })
    };
    slot.set(Arc::downgrade(&sync)).unwrap();
    database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO accounts(id,display_name,email,username,provider,auth_type,
                    imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
                    VALUES ('owner','Owner','owner@example.test','owner@example.test','generic','password',
                        'imap.example.test',993,'tls','smtp.example.test',465,'tls')",
                [],
            )?;
            db.execute(
                "INSERT INTO messages(id,account_id,subject,sender_name,sender_address,date)
                    VALUES ('message','owner','Index me','Peer','peer@example.test',unixepoch())",
                [],
            )?;
            super::correspondence::schedule_backfill(db)
        })
        .unwrap();
    let worker = tokio::spawn(super::run_in_background(sync.clone()));
    let finished = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        second_emission.notified(),
    )
    .await;
    worker.abort();
    finished.expect("contact indexing should wake for work scheduled during a backfill");
    assert!(emissions.load(Ordering::SeqCst) >= 2);
}
