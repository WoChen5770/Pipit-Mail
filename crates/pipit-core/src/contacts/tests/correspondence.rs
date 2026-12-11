use super::{account, address, cache, Fixture};
use crate::{
    blobs::BlobStore,
    config::DataPaths,
    contacts::{self, correspondence::*},
    database::Database,
    recipient_evidence,
    search::{SearchHandle, SearchRequest},
    sync::{enqueue_mutation, Mutation},
};
use rusqlite::{params, Connection};
use std::sync::Arc;

fn contact(db: &Connection, id: &str, email: &str, added: i64) {
    db.execute(
        "INSERT INTO contacts(id,email,email_key,display_name,name_key,created_at) VALUES (?1,?2,?3,?4,?4,?5)",
        params![email.to_lowercase(), email, email.to_lowercase(), format!("联系人 {id}"), added],
    )
    .unwrap();
}

fn scope(id: &str, direction: Direction) -> MailScope {
    MailScope {
        contact_id: id.into(),
        direction,
        unread_only: false,
        retained_read_ids: Vec::new(),
    }
}

fn set_date(db: &Connection, id: &str, date: i64) {
    db.execute("UPDATE messages SET date=?2 WHERE id=?1", params![id, date])
        .unwrap();
}

fn membership(db: &Connection, id: &str, folder: &str) {
    db.execute(
        "INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES
         (?1,?2,(SELECT COALESCE(MAX(uid),0)+1 FROM message_folders WHERE folder_id=?2),1)",
        params![id, folder],
    )
    .unwrap();
}

fn counts(database: &Database, id: &str) -> (u64, u64, Option<i64>) {
    let row = history(database, id).unwrap().contact;
    (
        row.received_count,
        row.sent_count,
        row.last_correspondence_at,
    )
}

#[test]
fn unread_totals_and_bulk_read_use_the_cross_account_incoming_scope() {
    let Fixture {
        database,
        directory: _root,
    } = Fixture::new();
    let (changed, untouched) = database
        .with_connection(|db| {
            let lin = address(" LIN@Example.test ", "林安");
            let a_recipient = [vec![address("me@example.test", "")], vec![], vec![]];
            let b_recipient = [vec![address("other@example.test", "")], vec![], vec![]];
            let first = cache(db, "a", "inbox", lin.clone(), a_recipient.clone());
            let copy = cache(db, "a", "all", lin.clone(), a_recipient);
            let archive = cache(db, "b", "archive", lin.clone(), b_recipient);
            let read = cache(db, "a", "inbox", lin.clone(), Default::default());
            let sent = cache(
                db,
                "a",
                "sent",
                address("me@example.test", ""),
                Default::default(),
            );
            let unrelated = cache(
                db,
                "a",
                "inbox",
                address("lin+other@example.test", ""),
                Default::default(),
            );
            let trashed = cache(db, "b", "inbox", lin, Default::default());
            for (id, owner) in [
                (&copy, "me@example.test"),
                (&archive, "other@example.test"),
                (&sent, "lin@example.test"),
            ] {
                let mut evidence = recipient_evidence::Evidence::default();
                evidence.visible(&[address(owner, "")]);
                evidence.store(db, id)?;
            }
            db.execute(
                "UPDATE messages SET date=20,message_id_header='incoming-copy' WHERE id IN (?1,?2)",
                params![first, copy],
            )?;
            db.execute("UPDATE messages SET is_read=1 WHERE id=?1", [&read])?;
            for id in [&first, &copy, &archive, &read, &sent, &unrelated, &trashed] {
                record(db, id)?;
            }
            db.execute(
                "UPDATE message_folders SET folder_id='b-trash' WHERE message_id=?1",
                [&trashed],
            )?;
            membership(db, &trashed, "b-all");
            Ok(([first, copy, archive], [sent, unrelated, trashed]))
        })
        .unwrap();
    let page = directory(
        &database,
        &DirectoryQuery {
            query: "lin@example.test".into(),
            ..Default::default()
        },
    )
    .unwrap();
    let lin = &page.contacts[0];
    assert_eq!(
        (lin.received_count, lin.unread_count, lin.sent_count),
        (3, 2, 1)
    );
    assert_eq!(
        mark_received_read(&database, "lin@example.test")
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["a", "b"],
    );
    assert!(mark_received_read(&database, "lin@example.test")
        .unwrap()
        .is_empty());
    assert_eq!(
        history(&database, "lin@example.test")
            .unwrap()
            .contact
            .unread_count,
        0
    );
    database.with_connection(|db| {
        let state = |id: &str| db.query_row(
            "SELECT is_read,(SELECT COUNT(*) FROM pending_ops p WHERE p.message_id=m.id AND p.kind='read')
             FROM messages m WHERE id=?1",
            [id], |row| Ok((row.get::<_, bool>(0)?, row.get::<_, usize>(1)?)),
        );
        for id in changed {
            assert_eq!(state(&id)?, (true, 1));
        }
        for id in untouched {
            assert_eq!(state(&id)?, (false, 0));
        }
        Ok(())
    }).unwrap();
}

#[test]
fn starring_a_contact_marks_existing_and_new_mail_and_respects_manual_stars() {
    let fixture = Fixture::new();
    let lin = contacts::save(&fixture.database, "lin@example.test", "林安").unwrap();
    let existing = fixture.receive("a", " LIN@Example.test ", "");
    let manual = fixture.receive("b", "lin@example.test", "");
    let delayed = fixture.receive("b", "lin@example.test", "");
    let junk = fixture.receive("a", "lin@example.test", "");
    let outgoing = fixture.cache(
        "a",
        "sent",
        address("me@example.test", ""),
        [vec![address("lin@example.test", "")], vec![], vec![]],
    );
    fixture
        .database
        .with_connection(|db| {
            for id in [&existing, &manual, &junk, &outgoing] {
                assert!(record_with_contact_star(db, id)?.is_none());
            }
            db.execute("UPDATE messages SET is_starred=1 WHERE id=?1", [&manual])?;
            db.execute(
                "UPDATE message_folders SET folder_id='a-junk' WHERE message_id=?1",
                [&junk],
            )?;
            schedule_backfill(db)
        })
        .unwrap();
    assert_eq!(
        set_starred(&fixture.database, &lin.id, true)
            .unwrap()
            .into_iter()
            .collect::<Vec<_>>(),
        ["a"],
    );
    assert!(
        history(&fixture.database, &lin.id)
            .unwrap()
            .contact
            .is_starred
    );
    let indexed = backfill(&fixture.database, 100).unwrap();
    assert!(indexed.advanced() && !indexed.has_more());
    assert_eq!(
        indexed
            .starred_accounts()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["b"]
    );

    let incoming = fixture.receive("a", "lin@example.test", "");
    let other = fixture.receive("a", "lin+other@example.test", "");
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                record_with_contact_star(db, &incoming)?.as_deref(),
                Some("a")
            );
            assert!(record_with_contact_star(db, &incoming)?.is_none());
            assert!(record_with_contact_star(db, &other)?.is_none());
            enqueue_mutation(db, &incoming, &Mutation::Star { value: false }, None)?;
            assert!(record_with_contact_star(db, &incoming)?.is_none());
            Ok(())
        })
        .unwrap();
    assert!(set_starred(&fixture.database, &lin.id, true)
        .unwrap()
        .is_empty());
    assert!(set_starred(&fixture.database, &lin.id, false)
        .unwrap()
        .is_empty());
    assert!(
        !history(&fixture.database, &lin.id)
            .unwrap()
            .contact
            .is_starred
    );
    contacts::cancel_save(&fixture.database, &lin.id).unwrap();
    assert!(set_starred(&fixture.database, &lin.id, true).is_err());
    let after = fixture.receive("a", "lin@example.test", "");
    fixture.database.with_connection(|db| {
        assert!(record_with_contact_star(db, &after)?.is_none());
        let state = |id: &str| db.query_row(
            "SELECT is_starred,(SELECT COUNT(*) FROM pending_ops p WHERE p.message_id=m.id AND p.kind='star')
             FROM messages m WHERE id=?1",
            [id], |row| Ok((row.get::<_, bool>(0)?, row.get::<_, usize>(1)?)),
        );
        assert_eq!(state(&existing)?, (true, 1));
        assert_eq!(state(&manual)?, (true, 0));
        assert_eq!(state(&delayed)?, (true, 1));
        assert_eq!(state(&incoming)?, (false, 2));
        for id in [&outgoing, &junk, &other, &after] {
            assert_eq!(state(id)?, (false, 0));
        }
        Ok(())
    }).unwrap();
}

#[test]
fn offline_history_preserves_direction_during_moves_and_excludes_special_mail() {
    let Fixture {
        database,
        directory: root,
    } = Fixture::new();
    let database = Arc::new(database);
    let paths = DataPaths::initialize(root.path()).unwrap();
    let blobs = BlobStore::new(paths, database.clone());
    let (latest, reply) = database.with_connection(|db| {
        contact(db, "lin", " Lin@example.test ".trim(), 100);
        contact(db, "other", "lin+other@example.test", 101);
        db.execute("INSERT INTO account_aliases(id,account_id,email,address_key) VALUES ('alias','b','Work@Example.test','work@example.test')", [])?;
        let remote_history = cache(db, "a", "all", address(" LIN@example.TEST ", "林安"), Default::default());
        let mut delivery = recipient_evidence::Evidence::default();
        delivery.headers(b"Delivered-To: Me@example.test\r\n\r\n");
        delivery.store(db, &remote_history)?;
        set_date(db, &remote_history, 50);
        for date in 51..=60 {
            let id = cache(db, "a", "inbox", address("lin@example.test", "林安"), Default::default());
            set_date(db, &id, date);
        }
        let latest = cache(db, "a", "inbox", address("lin@example.test", "林安"), Default::default());
        set_date(db, &latest, 90);
        membership(db, &latest, "a-all");
        let reply = cache(db, "b", "sent", address(" Work@Example.TEST ", ""), [
            vec![address("me@example.test", "")],
            vec![],
            vec![address(" LIN@Example.TEST ", "")],
        ]);
        set_date(db, &reply, 70);
        for role in ["drafts", "junk", "trash"] {
            let excluded = cache(db, "a", role, address("lin@example.test", "林安"),
                [vec![address("me@example.test", "")], vec![], vec![]]);
            membership(db, &excluded, "a-all");
            set_date(db, &excluded, 200);
        }
        let flagged = cache(db, "a", "inbox", address("lin@example.test", ""), Default::default());
        db.execute("UPDATE message_folders SET flags_json=?2 WHERE message_id=?1",
            params![flagged, serde_json::json!(["\\Draft"]).to_string()])?;
        let expunging = cache(db, "a", "inbox", address("lin@example.test", ""), Default::default());
        db.execute("UPDATE message_folders SET flags_json=?2 WHERE message_id=?1",
            params![expunging, serde_json::json!(["\\Deleted"]).to_string()])?;
        let unrelated = cache(db, "a", "inbox", address("lin+other@example.test", ""), Default::default());
        set_date(db, &unrelated, 300);
        let ambiguous = cache(db, "a", "custom", address("lin@example.test", ""), Default::default());
        set_date(db, &ambiguous, 210);
        db.execute("INSERT INTO recipient_backfill(id,through_rowid) SELECT 1,MAX(rowid) FROM messages", [])?;
        schedule_backfill(db)?;
        Ok((latest, reply))
    }).unwrap();

    assert!(history(&database, "lin@example.test").unwrap().preparing);
    assert!(!backfill(&database, 2).unwrap().has_more());
    assert_eq!(counts(&database, "lin@example.test"), (0, 0, None));
    while !recipient_evidence::backfill(&database, &blobs, 3)
        .unwrap()
        .0
    {}
    assert!(backfill(&database, 2).unwrap().has_more());
    while backfill(&database, 2).unwrap().has_more() {}
    assert!(!history(&database, "lin@example.test").unwrap().preparing);
    assert_eq!(counts(&database, "lin@example.test"), (12, 1, Some(90)));
    assert_eq!(
        counts(&database, "lin+other@example.test"),
        (1, 0, Some(300))
    );
    let received = scope("lin@example.test", Direction::Received);
    let sent = scope("lin@example.test", Direction::Sent);
    let outgoing = messages(&database, &sent, 0, 10).unwrap();
    assert_eq!(outgoing.len(), 1);
    assert_eq!(
        (&outgoing[0].id, outgoing[0].account_id.as_str()),
        (&reply, "b")
    );

    database
        .with_connection(|db| {
            enqueue_mutation(db, &latest, &Mutation::Archive, Some("a-inbox"))?;
            enqueue_mutation(
                db,
                &reply,
                &Mutation::Move {
                    folder_id: "b-custom".into(),
                },
                Some("b-sent"),
            )?;
            Ok(())
        })
        .unwrap();
    for pending in [true, false] {
        if !pending {
            database
                .with_connection(|db| {
                    for (id, source, destination) in [
                        (&latest, "a-inbox", "a-archive"),
                        (&reply, "b-sent", "b-custom"),
                    ] {
                        db.execute(
                            "DELETE FROM message_folders WHERE message_id=?1 AND folder_id=?2",
                            params![id, source],
                        )?;
                        membership(db, id, destination);
                        db.execute(
                            "UPDATE messages SET move_from=NULL,move_to=NULL WHERE id=?1",
                            [id],
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(counts(&database, "lin@example.test"), (12, 1, Some(90)));
        let rows = messages(&database, &received, 0, 20).unwrap();
        assert_eq!(rows.len(), 12);
        assert_eq!(
            (&rows[0].id, rows[0].folder_id.as_deref()),
            (&latest, Some("a-archive"))
        );
        let outgoing = messages(&database, &sent, 0, 20).unwrap();
        assert_eq!(
            (&outgoing[0].id, outgoing[0].folder_id.as_deref()),
            (&reply, Some("b-custom"))
        );
    }

    database
        .with_connection(|db| {
            enqueue_mutation(db, &latest, &Mutation::Delete, Some("a-archive"))?;
            db.execute("DELETE FROM messages WHERE id=?1", [&reply])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(counts(&database, "lin@example.test"), (11, 0, Some(60)));
    assert!(messages(&database, &sent, 0, 20).unwrap().is_empty());
}

#[test]
fn confirmed_copies_are_counted_once_and_sorting_precedes_pagination() {
    let fixture = Fixture::new();
    let db = &fixture.database;
    let preferred = db
        .with_connection(|db| {
            for (id, time) in [("quiet", 200), ("empty", 300), ("busy", 100)] {
                contact(db, id, &format!("{id}@example.test"), time);
            }
            let quiet = cache(
                db,
                "a",
                "inbox",
                address("quiet@example.test", ""),
                Default::default(),
            );
            set_date(db, &quiet, 95);
            record(db, &quiet)?;
            let copy_recipients = [
                vec![address("busy@example.test", "")],
                vec![address("BUSY@example.test", "")],
                vec![],
            ];
            let mut recipients = recipient_evidence::Evidence::default();
            recipients.visible(copy_recipients.iter().flatten());
            let mut ids = Vec::new();
            for (account, folder, sender) in [
                ("a", "all", "me@example.test"),
                ("a", "sent", "me@example.test"),
                ("b", "sent", "other@example.test"),
            ] {
                let id = cache(
                    db,
                    account,
                    folder,
                    address(sender, ""),
                    copy_recipients.clone(),
                );
                set_date(db, &id, 80);
                db.execute(
                    "UPDATE messages SET message_id_header='same@example.test' WHERE id=?1",
                    [&id],
                )?;
                recipients.store(db, &id)?;
                record(db, &id)?;
                ids.push(id);
            }
            membership(db, &ids[1], "a-all");
            db.execute(
                "UPDATE messages SET provider_message_id='confirmed-sent' WHERE id=?1",
                [&ids[1]],
            )?;
            Ok(ids.remove(1))
        })
        .unwrap();
    assert_eq!(counts(db, "busy@example.test"), (0, 2, Some(80)));
    let outgoing = messages(db, &scope("busy@example.test", Direction::Sent), 0, 20).unwrap();
    assert_eq!(outgoing.len(), 2);
    assert!(outgoing
        .iter()
        .any(|row| row.id == preferred && row.folder_id.as_deref() == Some("a-sent")));
    assert!(outgoing.iter().any(|row| row.account_id == "b"));
    for (sort, order, expected) in [
        (SortField::Name, SortOrder::Asc, ["busy", "empty", "quiet"]),
        (SortField::Name, SortOrder::Desc, ["quiet", "empty", "busy"]),
        (
            SortField::Received,
            SortOrder::Desc,
            ["quiet", "empty", "busy"],
        ),
        (
            SortField::Unread,
            SortOrder::Asc,
            ["empty", "busy", "quiet"],
        ),
        (SortField::Sent, SortOrder::Desc, ["busy", "empty", "quiet"]),
        (
            SortField::Count,
            SortOrder::Desc,
            ["busy", "quiet", "empty"],
        ),
        (SortField::Count, SortOrder::Asc, ["empty", "quiet", "busy"]),
        (
            SortField::Added,
            SortOrder::Desc,
            ["empty", "quiet", "busy"],
        ),
        (SortField::Added, SortOrder::Asc, ["busy", "quiet", "empty"]),
        (
            SortField::Recent,
            SortOrder::Desc,
            ["quiet", "busy", "empty"],
        ),
        (
            SortField::Recent,
            SortOrder::Asc,
            ["busy", "quiet", "empty"],
        ),
    ] {
        let mut request = DirectoryQuery {
            query: "联系人".into(),
            sort,
            order,
            limit: Some(1),
            offset: 0,
            ..Default::default()
        };
        for (offset, id) in expected.into_iter().enumerate() {
            request.offset = offset;
            let page = directory(db, &request).unwrap();
            assert_eq!(page.total, 3);
            assert_eq!(page.contacts[0].contact.id, format!("{id}@example.test"));
        }
    }
    contacts::rename(db, "busy@example.test", "改名").unwrap();
    let page = directory(
        db,
        &DirectoryQuery {
            query: " BUSY@example.TEST ".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.contacts[0].created_at, 100);
}

#[tokio::test]
async fn text_search_and_selection_share_the_directional_scope() {
    let root = tempfile::tempdir().unwrap();
    let paths = DataPaths::initialize(root.path()).unwrap();
    let database = Arc::new(Database::open(&paths.database).unwrap());
    let (incoming, already_read) = database
        .with_connection(|db| {
            account(db, "a", "me@example.test");
            contact(db, "lin", "lin@example.test", 10);
            let incoming = cache(
                db,
                "a",
                "inbox",
                address("lin@example.test", ""),
                Default::default(),
            );
            let unrelated = cache(
                db,
                "a",
                "inbox",
                address("somebody@example.test", ""),
                Default::default(),
            );
            let already_read = cache(
                db,
                "a",
                "archive",
                address("lin@example.test", ""),
                [vec![address("me@example.test", "")], vec![], vec![]],
            );
            db.execute("UPDATE messages SET is_read=1 WHERE id=?1", [&already_read])?;
            let outgoing = cache(
                db,
                "a",
                "sent",
                address("me@example.test", ""),
                Default::default(),
            );
            let mut recipients = recipient_evidence::Evidence::default();
            recipients.visible(&[address("lin@example.test", "")]);
            recipients.store(db, &outgoing)?;
            for id in [&incoming, &already_read, &unrelated, &outgoing] {
                db.execute(
                    "UPDATE messages SET body_text='project invoice' WHERE id=?1",
                    [id],
                )?;
                record(db, id)?;
            }
            Ok((incoming, already_read))
        })
        .unwrap();
    let blobs = BlobStore::new(paths.clone(), database.clone());
    let index = SearchHandle::start(paths.search_index, database.clone(), blobs).unwrap();
    index.wait_until_ready().await.unwrap();
    let mut unread = scope("lin@example.test", Direction::Received);
    assert_eq!(messages(&database, &unread, 0, 10).unwrap().len(), 2);
    unread.unread_only = true;
    assert_eq!(messages(&database, &unread, 0, 1).unwrap()[0].id, incoming);
    assert!(messages(&database, &unread, 1, 1).unwrap().is_empty());
    let request = SearchRequest {
        query: "invoice".into(),
        correspondence: Some(unread.clone()),
        limit: 1,
        ..Default::default()
    };
    let page = index.query(request.clone()).await.unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.hits[0].id, incoming);

    let ids = index.matching_ids(request.clone()).await.unwrap();
    assert_eq!(ids, vec![incoming.clone()]);
    let rows = search_summaries(&database, &unread, &ids).unwrap();
    assert_eq!(rows[0].folder_id.as_deref(), Some("a-inbox"));
    assert_eq!(
        selectable(&database, &unread, Some(&ids)).unwrap()[0].id,
        incoming
    );
    assert_eq!(selectable(&database, &unread, None).unwrap().len(), 1);
    assert!(
        search_summaries(&database, &unread, std::slice::from_ref(&already_read))
            .unwrap()
            .is_empty()
    );
    database
        .with_connection(|db| {
            db.execute("UPDATE messages SET is_read=1 WHERE id=?1", [&incoming])?;
            Ok(())
        })
        .unwrap();
    assert!(index
        .matching_ids(request.clone())
        .await
        .unwrap()
        .is_empty());
    unread.retained_read_ids.push(incoming.clone());
    assert_eq!(messages(&database, &unread, 0, 10).unwrap()[0].id, incoming);
    assert_eq!(
        selectable(&database, &unread, None).unwrap()[0].id,
        incoming
    );
    assert_eq!(
        index
            .matching_ids(SearchRequest {
                correspondence: Some(unread.clone()),
                ..request
            })
            .await
            .unwrap(),
        ids
    );
    assert_eq!(
        index
            .query(SearchRequest {
                correspondence: Some(scope("missing@example.test", Direction::Received)),
                ..Default::default()
            })
            .await
            .unwrap()
            .total,
        0
    );
    database
        .with_connection(|db| {
            db.execute("UPDATE messages SET is_deleted=1 WHERE id=?1", [&incoming])?;
            Ok(())
        })
        .unwrap();
    assert!(selectable(&database, &unread, Some(&ids))
        .unwrap()
        .is_empty());
    assert!(search_summaries(&database, &unread, &ids)
        .unwrap()
        .is_empty());
    index.shutdown().await.unwrap();
}
