use super::*;
use crate::{
    aliases::{self, AccountAlias},
    recipient_evidence::{self, Evidence},
    search::{SearchHandle, SearchRequest},
};

#[test]
fn alias_addresses_are_validated_and_owned_by_one_account() {
    let fixture = Fixture::new();
    let (first, _) = fixture.account("generic");
    let (second, _) = fixture.account("qq");
    let alias = |account_id: &str, email: &str| AccountAlias {
        id: String::new(),
        account_id: account_id.into(),
        email: email.into(),
        display_name: "  Support  ".into(),
        send_enabled: false,
    };
    let saved = aliases::save(
        &fixture.database,
        alias(&first, " Support+Help@Example.TEST "),
    )
    .unwrap();
    assert_eq!(saved.email, "Support+Help@example.test");
    assert_eq!(saved.display_name, "Support");
    assert!(!saved.send_enabled);
    for invalid in [
        "invalid",
        "SENDER@example.test",
        "support+help@example.test",
    ] {
        assert!(aliases::save(&fixture.database, alias(&first, invalid)).is_err());
    }
    assert!(aliases::save(
        &fixture.database,
        alias(&second, "support+help@example.test")
    )
    .is_ok());
    assert!(aliases::save(&fixture.database, alias(&first, "supporthelp@example.test")).is_ok());
    let foreign_edit = AccountAlias {
        account_id: second.clone(),
        email: "changed@example.test".into(),
        ..saved.clone()
    };
    assert!(aliases::save(&fixture.database, foreign_edit).is_err());
    aliases::delete(&fixture.database, &second, &saved.id).unwrap();
    assert!(aliases::list(&fixture.database)
        .unwrap()
        .iter()
        .any(|item| item.id == saved.id));
    fixture
        .database
        .with_connection(|db| {
            db.execute("DELETE FROM accounts WHERE id=?1", [&first])?;
            Ok(())
        })
        .unwrap();
    assert_eq!(aliases::list(&fixture.database).unwrap().len(), 1);
}

#[tokio::test]
async fn recipient_alias_matches_use_saved_and_delivery_headers_without_narrowing_inboxes() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let (other_account, other_inbox) = fixture.account("qq");
    let saved = fixture.message(&account, &inbox, "Invoice", false);
    let delivered = fixture.message(&account, &inbox, "Invoice", false);
    let unmatched = fixture.message(&account, &inbox, "Invoice", false);
    let other = fixture.message(&other_account, &other_inbox, "Invoice", false);
    let raw = b"From: bills@example.test\r\nTo: team: Someone <team@example.test>;\r\n\
        Delivered-To: <Support+HELP@example.test>\r\nX-Original-To: support+help@example.test\r\n\
        X-Original-To: orders@example.test\r\nDelivered-To: sender@example.test\r\n\r\nInvoice";
    let blob = fixture
        .sync
        .blobs
        .store_eml(&account, &delivered, "2026-12", raw)
        .unwrap();
    fixture.sync.blobs.link_eml(&delivered, &blob).unwrap();
    fixture.database.with_connection(|db| {
        db.execute(
            "UPDATE messages SET date=1,to_json=?2,cc_json=?3,bcc_json=?4 WHERE id=?1",
            params![saved, r#"[{"name":"","address":"sender@example.test"}]"#,
                r#"[{"name":"","address":"support+help@EXAMPLE.test"}]"#,
                r#"[{"name":"","address":"other-only@example.test"}]"#],
        )?;
        db.execute("UPDATE messages SET date=2,is_read=1,is_starred=1 WHERE id=?1", [&delivered])?;
        db.execute("UPDATE messages SET date=3 WHERE id=?1", [&unmatched])?;
        db.execute("UPDATE messages SET date=4 WHERE id=?1", [&other])?;
        db.execute("INSERT INTO recipient_backfill(id,through_rowid) SELECT 1,MAX(rowid) FROM messages", [])?;
        Ok(())
    }).unwrap();
    let (complete, _) =
        recipient_evidence::backfill(&fixture.database, &fixture.sync.blobs, 1).unwrap();
    assert!(!complete);
    while !recipient_evidence::backfill(&fixture.database, &fixture.sync.blobs, 2)
        .unwrap()
        .0
    {}
    let mut evidence = Evidence::default();
    evidence.headers(b"Bcc: support+help@example.test\r\n\r\n");
    fixture
        .database
        .with_connection(|db| {
            evidence.store(db, &other)?;
            Ok(())
        })
        .unwrap();

    let add_alias = |account_id: &str, email: &str| {
        aliases::save(
            &fixture.database,
            AccountAlias {
                id: String::new(),
                account_id: account_id.into(),
                email: email.into(),
                display_name: String::new(),
                send_enabled: false,
            },
        )
        .unwrap()
    };
    let support = add_alias(&account, "Support+Help@example.test");
    let orders = add_alias(&account, "orders@example.test");
    add_alias(&other_account, "other-only@example.test");
    assert!(mailbox::recipient_matches(&fixture.database, &other)
        .unwrap()
        .matched_aliases
        .is_empty());
    let other_support = add_alias(&other_account, "support+help@example.test");
    assert_eq!(
        mailbox::recipient_matches(&fixture.database, &other)
            .unwrap()
            .matched_aliases[0]
            .id,
        other_support.id
    );

    let matches = mailbox::recipient_matches(&fixture.database, &saved).unwrap();
    assert!(matches.primary_recipient);
    assert_eq!(
        matches
            .matched_aliases
            .iter()
            .map(|item| &item.id)
            .collect::<Vec<_>>(),
        [&support.id]
    );
    let matches = mailbox::headers(&fixture.database, &delivered)
        .unwrap()
        .recipient_matches;
    assert!(!matches.primary_recipient);
    assert_eq!(
        matches
            .matched_aliases
            .iter()
            .map(|item| &item.id)
            .collect::<Vec<_>>(),
        [&orders.id, &support.id]
    );
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, None).unwrap(),
        mailbox::InboxCounts {
            all: 4,
            unread: 3,
            starred: 1
        }
    );
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, Some(&inbox)).unwrap(),
        mailbox::InboxCounts {
            all: 3,
            unread: 2,
            starred: 1
        }
    );
    assert_eq!(
        fixture.view(MailView::Inbox, None),
        [
            other.clone(),
            unmatched.clone(),
            delivered.clone(),
            saved.clone()
        ]
    );
    assert_eq!(
        fixture.view(MailView::Folder, Some(inbox.clone())),
        [unmatched, delivered.clone(), saved.clone()]
    );

    let search = SearchHandle::start(
        fixture.sync.blobs.paths().search_index.clone(),
        fixture.database.clone(),
        fixture.sync.blobs.clone(),
    )
    .unwrap();
    search.wait_until_ready().await.unwrap();
    let query = SearchRequest {
        query: "Invoice".into(),
        folder_id: Some(inbox),
        starred_only: true,
        ..SearchRequest::default()
    };
    assert_eq!(
        search.matching_ids(query.clone()).await.unwrap(),
        std::slice::from_ref(&delivered)
    );
    aliases::delete(&fixture.database, &account, &support.id).unwrap();
    assert!(mailbox::recipient_matches(&fixture.database, &saved)
        .unwrap()
        .matched_aliases
        .is_empty());
    assert_eq!(search.matching_ids(query).await.unwrap(), [delivered]);
    search.shutdown().await.unwrap();
}
