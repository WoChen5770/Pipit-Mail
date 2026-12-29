use crate::{
    accounts::Accounts,
    attachments::{AttachmentCategory, AttachmentQuery},
    blobs::BlobStore,
    compose::{ComposeKind, Draft},
    config::DataPaths,
    contacts::{
        self,
        correspondence::{directory, DirectoryQuery},
        ContactSource,
    },
    database::Database,
    events::CoreEvent,
    mailbox::{self, MailAddress, MailFilter, MailListRequest, MailListScope, MailView},
    rules::{self, Action, Condition, Field, MatchMode, Operator, Rule},
    secrets::MemorySecretStore,
    signatures,
    sync::{MailSync, Mutation},
};
use mail_parser::MessageParser;
use rusqlite::params;
use std::{
    io::Read,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;
use uuid::Uuid;

mod mail_identities;

pub(crate) struct Fixture {
    _directory: TempDir,
    pub(crate) sync: Arc<MailSync>,
    pub(crate) database: Arc<Database>,
    events: Arc<Mutex<Vec<CoreEvent>>>,
}

impl Fixture {
    pub(crate) fn new() -> Self {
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
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = events.clone();
        let sync = MailSync::new(database.clone(), blobs, accounts, move |event| {
            captured.lock().unwrap().push(event)
        });
        Self {
            _directory: directory,
            sync,
            database,
            events,
        }
    }

    pub(crate) fn account(&self, provider: &str) -> (String, String) {
        let id = Uuid::new_v4().to_string();
        let folder = format!("{provider}-inbox");
        self.database.with_connection(|db| {
            db.execute("INSERT INTO accounts(id,display_name,email,username,provider,auth_type,
                imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
                VALUES (?1,?2,'sender@example.test','sender@example.test',?2,'password',
                    'imap.example.test',993,'tls','smtp.example.test',465,'tls')", params![id,provider])?;
            db.execute("INSERT INTO folders(id,account_id,name,role,uidvalidity) VALUES (?1,?2,'INBOX','inbox',10)", params![folder,id])?;
            Ok(())
        }).unwrap();
        (id, folder)
    }

    pub(crate) fn message(
        &self,
        account: &str,
        folder: &str,
        subject: &str,
        arrival: bool,
    ) -> String {
        let id = Uuid::new_v4().to_string();
        self.database.with_connection(|db| {
            db.execute("INSERT INTO messages(id,account_id,subject,sender_name,sender_address,date,is_arrival)
                VALUES (?1,?2,?3,'财务','bills@example.test',unixepoch(),?4)", params![id,account,subject,arrival])?;
            db.execute("INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity)
                VALUES (?1,?2,(SELECT coalesce(max(uid),0)+1 FROM message_folders WHERE folder_id=?2),10)", params![id,folder])?;
            mailbox::update_unread(db, account)?;
            Ok(())
        }).unwrap();
        id
    }

    fn contact_incoming(&self, account: &str, folder: &str, peer: &str, name: &str) -> String {
        let id = self.message(account, folder, "Contact exchange", false);
        self.database
            .with_connection(|db| {
                let transaction = db.transaction()?;
                transaction.execute(
                    "UPDATE messages SET sender_address=?2,sender_name=?3 WHERE id=?1",
                    params![id, peer, name],
                )?;
                contacts::correspondence::record(&transaction, &id)?;
                transaction.commit()?;
                Ok(())
            })
            .unwrap();
        id
    }

    fn view(&self, view: MailView, folder_id: Option<String>) -> Vec<String> {
        mailbox::messages(
            &self.database,
            &MailListRequest {
                scope: MailListScope {
                    view,
                    folder_id,
                    filter: MailFilter::All,
                    retained_read_ids: Vec::new(),
                    group: None,
                },
                offset: 0,
                limit: 100,
            },
        )
        .unwrap()
        .into_iter()
        .map(|message| message.id)
        .collect()
    }
}

#[tokio::test]
async fn unread_pages_keep_opened_read_mail_in_order_and_respect_folder_scope() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let (other, other_inbox) = fixture.account("qq");
    let opened = fixture.message(&account, &inbox, "Opened", false);
    let unread = fixture.message(&account, &inbox, "Still unread", false);
    let older_read = fixture.message(&account, &inbox, "Already read", false);
    let other_read = fixture.message(&other, &other_inbox, "Different inbox", false);
    fixture
        .database
        .with_connection(|db| {
            db.execute("UPDATE messages SET date=100 WHERE id=?1", [&unread])?;
            Ok(())
        })
        .unwrap();
    fixture
        .sync
        .mutate(
            &[opened.clone(), older_read, other_read.clone()],
            &Mutation::Read { value: true },
            None,
        )
        .await
        .unwrap();

    let counts = mailbox::inbox_counts(&fixture.database, Some(&inbox)).unwrap();
    assert_eq!(counts.unread, 1);
    let mut request = MailListRequest {
        scope: MailListScope {
            view: MailView::Folder,
            folder_id: Some(inbox),
            filter: MailFilter::Unread,
            retained_read_ids: vec![opened.clone(), other_read],
            group: None,
        },
        offset: 0,
        limit: 1,
    };
    let read_page = mailbox::messages(&fixture.database, &request).unwrap();
    assert_eq!(read_page[0].id, opened);
    assert!(read_page[0].is_read);
    request.offset = 1;
    let unread_page = mailbox::messages(&fixture.database, &request).unwrap();
    assert_eq!(unread_page[0].id, unread);
    assert!(!unread_page[0].is_read);
    request.offset = 2;
    assert!(mailbox::messages(&fixture.database, &request)
        .unwrap()
        .is_empty());

    request.offset = 0;
    request.scope.retained_read_ids.clear();
    let reopened_view = mailbox::messages(&fixture.database, &request).unwrap();
    assert_eq!(reopened_view[0].id, unread);
}

#[tokio::test]
async fn archive_uses_existing_folder_gmail_all_or_creates_placeholder() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let message = fixture.message(&account, &inbox, "Archive me", false);
    fixture.database.with_connection(|db| {
        db.execute("INSERT INTO folders(id,account_id,name,role) VALUES ('archive',?1,'Archive','archive')", [&account])?;
        Ok(())
    }).unwrap();
    fixture
        .sync
        .mutate(
            std::slice::from_ref(&message),
            &Mutation::Archive,
            Some(&inbox),
        )
        .await
        .unwrap();
    fixture.database.with_connection(|db| {
        assert_eq!(db.query_row("SELECT move_to FROM messages WHERE id=?1", [&message], |row| row.get::<_,String>(0))?, "archive");
        assert!(!db.query_row("SELECT json_extract(payload_json,'$.ensure_target') FROM pending_ops WHERE message_id=?1", [&message], |row| row.get::<_,bool>(0))?);
        Ok(())
    }).unwrap();
    fixture
        .sync
        .mutate(
            std::slice::from_ref(&message),
            &Mutation::Archive,
            Some("archive"),
        )
        .await
        .unwrap();
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                db.query_row(
                    "SELECT COUNT(*) FROM pending_ops WHERE message_id=?1",
                    [&message],
                    |row| row.get::<_, i64>(0)
                )?,
                1
            );
            Ok(())
        })
        .unwrap();

    let (gmail, gmail_inbox) = fixture.account("gmail");
    let gmail_message = fixture.message(&gmail, &gmail_inbox, "Gmail archive", false);
    fixture.database.with_connection(|db| {
        db.execute("INSERT INTO folders(id,account_id,name,role) VALUES ('all',?1,'[Gmail]/All Mail','all')", [&gmail])?;
        Ok(())
    }).unwrap();
    fixture
        .sync
        .mutate(
            std::slice::from_ref(&gmail_message),
            &Mutation::Archive,
            Some(&gmail_inbox),
        )
        .await
        .unwrap();
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                db.query_row(
                    "SELECT move_to FROM messages WHERE id=?1",
                    [&gmail_message],
                    |row| row.get::<_, String>(0)
                )?,
                "all"
            );
            Ok(())
        })
        .unwrap();

    let (empty, empty_inbox) = fixture.account("qq");
    let automatic = fixture.message(&empty, &empty_inbox, "Auto archive", false);
    fixture
        .sync
        .mutate(
            std::slice::from_ref(&automatic),
            &Mutation::Archive,
            Some(&empty_inbox),
        )
        .await
        .unwrap();
    fixture.database.with_connection(|db| {
        let (name, role): (String,String) = db.query_row("SELECT f.name,f.role FROM folders f JOIN messages m ON m.move_to=f.id WHERE m.id=?1", [&automatic], |row| Ok((row.get(0)?,row.get(1)?)))?;
        assert_eq!((name.as_str(),role.as_str()),("Archive","archive"));
        assert!(db.query_row("SELECT json_extract(payload_json,'$.ensure_target') FROM pending_ops WHERE message_id=?1", [&automatic], |row| row.get::<_,bool>(0))?);
        Ok(())
    }).unwrap();
}

#[tokio::test]
async fn inbox_counts_include_all_pages_and_follow_local_mail_changes() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let (other, other_inbox) = fixture.account("qq");
    let unread = fixture.message(&account, &inbox, "未读", false);
    let read_starred = fixture.message(&account, &inbox, "已读星标", false);
    let other_starred = fixture.message(&other, &other_inbox, "其他账户星标", false);
    fixture.database.with_connection(|db| {
        db.execute("INSERT INTO folders(id,account_id,name,role,uidvalidity) VALUES
            ('archive',?1,'Archive','archive',10), ('extra-inbox',?1,'Other inbox','inbox',10)", [&account])?;
        db.execute("INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES (?1,'extra-inbox',1,10)", [&unread])?;
        Ok(())
    }).unwrap();
    let archived = fixture.message(&account, "archive", "归档星标", false);
    fixture
        .sync
        .mutate(
            &[
                read_starred.clone(),
                other_starred.clone(),
                archived.clone(),
            ],
            &Mutation::Star { value: true },
            None,
        )
        .await
        .unwrap();
    fixture
        .sync
        .mutate(
            std::slice::from_ref(&read_starred),
            &Mutation::Read { value: true },
            None,
        )
        .await
        .unwrap();

    let first_page = mailbox::messages(
        &fixture.database,
        &MailListRequest {
            scope: MailListScope {
                view: MailView::Inbox,
                folder_id: None,
                filter: MailFilter::All,
                retained_read_ids: Vec::new(),
                group: None,
            },
            offset: 0,
            limit: 1,
        },
    )
    .unwrap();
    assert_eq!(first_page.len(), 1);
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, None).unwrap(),
        mailbox::InboxCounts {
            all: 3,
            unread: 2,
            starred: 2
        }
    );
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, Some(&inbox)).unwrap(),
        mailbox::InboxCounts {
            all: 2,
            unread: 1,
            starred: 1
        }
    );
    let totals = mailbox::sidebar_totals(&fixture.database).unwrap();
    assert_eq!(totals.inbox, 3);
    assert_eq!(totals.account_inboxes[&account], 2);
    assert_eq!(totals.account_inboxes[&other], 1);
    assert_eq!(totals.folders[&inbox], 2);
    assert_eq!(totals.folders["extra-inbox"], 1);
    assert_eq!(totals.folders["archive"], 1);

    fixture
        .sync
        .mutate(
            std::slice::from_ref(&unread),
            &Mutation::Read { value: true },
            None,
        )
        .await
        .unwrap();
    fixture
        .sync
        .mutate(&[unread], &Mutation::Star { value: true }, None)
        .await
        .unwrap();
    fixture
        .sync
        .mutate(
            &[read_starred],
            &Mutation::Move {
                folder_id: "archive".into(),
            },
            Some(&inbox),
        )
        .await
        .unwrap();
    fixture
        .sync
        .mutate(
            &[archived],
            &Mutation::Move {
                folder_id: inbox.clone(),
            },
            Some("archive"),
        )
        .await
        .unwrap();
    fixture
        .sync
        .mutate(&[other_starred], &Mutation::Delete, Some(&other_inbox))
        .await
        .unwrap();
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, None).unwrap(),
        mailbox::InboxCounts {
            all: 2,
            unread: 1,
            starred: 2
        }
    );
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, Some(&other_inbox)).unwrap(),
        mailbox::InboxCounts {
            all: 0,
            unread: 0,
            starred: 0
        }
    );
    let totals = mailbox::sidebar_totals(&fixture.database).unwrap();
    assert_eq!(totals.inbox, 2);
    assert_eq!(totals.account_inboxes[&account], 2);
    assert_eq!(totals.folders[&inbox], 2);
    assert_eq!(totals.folders["archive"], 1);
    assert_eq!(totals.folders[&other_inbox], 0);
}

#[test]
fn sender_subject_groups_cover_all_pages_and_respect_mail_filters_and_folders() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let (other, other_inbox) = fixture.account("qq");
    let newest = fixture.message(&account, &inbox, "每日账单", false);
    let oldest = fixture.message(&other, &other_inbox, " 每日账单 ", false);
    let different_sender = fixture.message(&account, &inbox, "每日账单", false);
    let different_subject = fixture.message(&account, &inbox, "Re: 每日账单", false);
    let blank_sender_a = fixture.message(&account, &inbox, "每日账单", false);
    let blank_sender_b = fixture.message(&account, &inbox, "每日账单", false);
    let blank_subject_a = fixture.message(&account, &inbox, "", false);
    let blank_subject_b = fixture.message(&account, &inbox, " ", false);
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE messages SET date=10000,is_read=1,is_starred=1 WHERE id=?1",
                [&newest],
            )?;
            db.execute(
                "UPDATE messages SET date=1,sender_address=' BILLS@EXAMPLE.TEST ' WHERE id=?1",
                [&oldest],
            )?;
            db.execute(
                "UPDATE messages SET date=9000,sender_address='other@example.test' WHERE id=?1",
                [&different_sender],
            )?;
            db.execute(
                "UPDATE messages SET date=8000 WHERE id=?1",
                [&different_subject],
            )?;
            db.execute(
                "UPDATE messages SET date=7000,sender_address='' WHERE id IN (?1,?2)",
                [&blank_sender_a, &blank_sender_b],
            )?;
            db.execute(
                "UPDATE messages SET date=6000 WHERE id IN (?1,?2)",
                [&blank_subject_a, &blank_subject_b],
            )?;
            Ok(())
        })
        .unwrap();

    let mut request = MailListRequest {
        scope: MailListScope {
            view: MailView::Inbox,
            folder_id: None,
            filter: MailFilter::All,
            retained_read_ids: Vec::new(),
            group: None,
        },
        offset: 0,
        limit: 1,
    };
    let first = mailbox::message_groups(&fixture.database, &request).unwrap();
    assert_eq!(first[0].summary.id, newest);
    let group = first.into_iter().next().unwrap().group.unwrap();
    assert_eq!(group.key.sender_address, "bills@example.test");
    assert_eq!(group.key.subject, "每日账单");
    assert_eq!((group.count, group.unread), (2, 1));
    request.offset = 1;
    request.limit = 20;
    let singles = mailbox::message_groups(&fixture.database, &request).unwrap();
    assert_eq!(singles.len(), 6);
    assert!(singles.iter().all(|row| row.group.is_none()));
    assert_eq!(singles[0].summary.id, different_sender);
    assert_eq!(singles[1].summary.id, different_subject);
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, None).unwrap().all,
        8
    );

    request.offset = 0;
    request.scope.group = Some(group.key);
    request.limit = 1;
    assert_eq!(
        mailbox::messages(&fixture.database, &request).unwrap()[0].id,
        newest
    );
    request.offset = 1;
    assert_eq!(
        mailbox::messages(&fixture.database, &request).unwrap()[0].id,
        oldest
    );
    request.offset = 0;
    request.limit = 20;
    request.scope.filter = MailFilter::Unread;
    assert_eq!(
        mailbox::messages(&fixture.database, &request).unwrap()[0].id,
        oldest
    );
    request.scope.retained_read_ids.push(newest.clone());
    assert_eq!(
        mailbox::messages(&fixture.database, &request)
            .unwrap()
            .len(),
        2
    );
    request.scope.filter = MailFilter::Starred;
    assert_eq!(
        mailbox::messages(&fixture.database, &request).unwrap()[0].id,
        newest
    );
    request.scope.filter = MailFilter::All;
    request.scope.view = MailView::Folder;
    request.scope.folder_id = Some(inbox);
    assert_eq!(
        mailbox::messages(&fixture.database, &request)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn sidebar_totals_count_local_and_remote_drafts_once() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let local = Uuid::new_v4().to_string();
    fixture.database.with_connection(|db| {
        db.execute("INSERT INTO folders(id,account_id,name,role) VALUES ('drafts',?1,'Drafts','drafts')", [&account])?;
        db.execute("INSERT INTO drafts(id,account_id) VALUES (?1,?2)", params![local, account])?;
        Ok(())
    }).unwrap();
    let mirror = fixture.message(&account, "drafts", "Mirrored local draft", false);
    fixture.message(&account, "drafts", "Remote draft", false);
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE messages SET message_id_header=?1 WHERE id=?2",
                params![format!("{local}@draft.pipit.local"), mirror],
            )?;
            Ok(())
        })
        .unwrap();
    let totals = mailbox::sidebar_totals(&fixture.database).unwrap();
    assert_eq!(totals.folders["drafts"], 2);
    assert_eq!(totals.inbox, 0);
}

#[tokio::test]
async fn unified_inbox_and_offline_rules_persist_and_emit_after_mute() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    for provider in ["qq", "gmail", "outlook"] {
        let (account, folder) = fixture.account(provider);
        fixture.message(&account, &folder, "普通邮件", false);
    }
    let first = fixture.message(&account, &inbox, "发票 11 月", true);
    let second = fixture.message(&account, &inbox, "本周通知", true);
    fixture.database.with_connection(|db| {
        db.execute("INSERT INTO folders(id,account_id,name,role) VALUES ('bills',?1,'Bills','archive')", [&account])?;
        Ok(())
    }).unwrap();
    let initial = fixture.view(MailView::Inbox, None);
    assert_eq!(initial.len(), 5);
    assert_eq!(mailbox::folders(&fixture.database).unwrap().inbox_unread, 5);
    rules::save(
        &fixture.database,
        Rule {
            id: String::new(),
            name: "发票".into(),
            enabled: true,
            priority: 0,
            match_mode: MatchMode::All,
            conditions: vec![
                Condition {
                    field: Field::Account,
                    operator: Operator::Equals,
                    value: account.clone(),
                },
                Condition {
                    field: Field::Subject,
                    operator: Operator::Contains,
                    value: "发票".into(),
                },
            ],
            actions: vec![
                Action::Move {
                    folder_id: "bills".into(),
                },
                Action::MarkRead,
                Action::Star,
                Action::MuteNotification,
            ],
        },
    )
    .unwrap();

    fixture.sync.process_arrivals(&account).unwrap();
    fixture.sync.process_arrivals(&account).unwrap();
    assert_eq!(
        fixture.view(MailView::Folder, Some("bills".into())),
        vec![first.clone()]
    );
    assert_eq!(fixture.view(MailView::Starred, None), vec![first.clone()]);
    assert!(!fixture.view(MailView::Inbox, None).contains(&first));
    assert_eq!(mailbox::folders(&fixture.database).unwrap().inbox_unread, 4);
    let mail = mailbox::headers(&fixture.database, &first).unwrap();
    assert!(mail.summary.is_read && mail.summary.is_starred);
    let commands = fixture
        .database
        .with_connection(|db| {
            let mut stmt = db.prepare("SELECT kind FROM pending_ops ORDER BY rowid")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .unwrap();
    assert_eq!(commands, vec!["move", "read", "star"]);
    let notifications = fixture
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            CoreEvent::NewMail { messages } => Some(
                messages
                    .iter()
                    .map(|message| message.message_id.clone())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(notifications, vec![second.clone()]);

    fixture
        .sync
        .mutate(&[second], &Mutation::Read { value: true }, None)
        .await
        .unwrap();
    assert_eq!(mailbox::folders(&fixture.database).unwrap().inbox_unread, 3);
}

#[tokio::test]
async fn cached_mime_attachments_deduplicate_and_read_offline() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("qq");
    let raw = b"Subject: demo\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=fence\r\n\r\n--fence\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nhi\r\n--fence\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=f.pdf\r\nContent-Transfer-Encoding: base64\r\n\r\naGVsbG8=\r\n--fence--\r\n";
    for index in 1..=2 {
        let id = fixture.message(&account, &inbox, "发票", false);
        let address = format!("attachment-{index}");
        let eml = fixture
            .sync
            .blobs
            .store_eml(&account, &id, "2026-11", raw)
            .unwrap();
        fixture.sync.blobs.link_eml(&id, &eml).unwrap();
        fixture.database.with_connection(|db| {
            db.execute("INSERT INTO attachments(id,message_id,part_id,filename,mime_type) VALUES (?1,?2,'2','发票.pdf','application/pdf')", params![address,id])?;
            Ok(())
        }).unwrap();
        assert_eq!(fixture.sync.raw_message(&id).await.unwrap(), raw);
    }
    let rows = fixture
        .sync
        .attachments(&AttachmentQuery {
            query: "发票".into(),
            category: AttachmentCategory::Documents,
            limit: 25,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert!(!row.downloaded);
        let entry = fixture.sync.download_attachment(&row.id).await.unwrap();
        let mut bytes = Vec::new();
        fixture
            .sync
            .open_cached_attachment(&entry)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, b"hello");
    }
    fixture
        .database
        .with_connection(|db| {
            let references: i64 =
                db.query_row("SELECT ref_count FROM attachment_blobs", [], |row| {
                    row.get(0)
                })?;
            assert_eq!(references, 2);
            Ok(())
        })
        .unwrap();
}

#[test]
fn saves_and_recovers_draft_with_private_bcc_and_durable_outbox() {
    let fixture = Fixture::new();
    let (account, _) = fixture.account("generic");
    let signature = signatures::save_dedicated(&fixture.database, &account, "<p>财务</p>".into())
        .unwrap()
        .unwrap();
    let mut draft = Draft {
        id: Uuid::new_v4().to_string(),
        account_id: account.clone(),
        subject: "对账单".into(),
        html: "<p>初稿</p>".into(),
        to: vec![MailAddress {
            name: String::new(),
            address: "to@example.test".into(),
        }],
        cc: Vec::new(),
        bcc: Vec::new(),
        asset_ids: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        signature_id: Some(signature.id),
        sender: None,
        signature_automatic: None,
        recipient_input: Default::default(),
        send_separately: false,
        signature_html: signature.html,
        kind: ComposeKind::New,
        updated_at: 0,
    };
    fixture.sync.save_draft(&draft, false).unwrap();
    draft.html = "<p>修改稿</p>".into();
    draft.cc.push(MailAddress {
        name: String::new(),
        address: "cc@example.test".into(),
    });
    draft.bcc.push(MailAddress {
        name: String::new(),
        address: "private@example.test".into(),
    });
    draft.asset_ids.push(
        fixture
            .sync
            .import_compose_asset(
                &draft.id,
                &account,
                "file.bin",
                "application/octet-stream",
                false,
                b"content",
            )
            .unwrap()
            .id,
    );
    fixture.sync.save_draft(&draft, true).unwrap();
    let recovered = fixture.sync.drafts(Some(&account)).unwrap().pop().unwrap();
    assert_eq!(recovered.html, draft.html);
    assert_eq!(recovered.cc[0].address, "cc@example.test");
    assert_eq!(recovered.bcc[0].address, "private@example.test");
    fixture.sync.queue_send(&recovered).unwrap();
    assert!(fixture.sync.drafts(None).unwrap().is_empty());
    let spool = fixture
        .database
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT eml_path FROM outbox WHERE id=?1",
                [&draft.id],
                |row| row.get::<_, String>(0),
            )?)
        })
        .unwrap();
    let raw = fixture.sync.blobs.read_eml(&spool).unwrap();
    let parsed = MessageParser::default().parse(&raw).unwrap();
    assert_eq!(parsed.subject(), Some("对账单"));
    assert!(parsed.bcc().is_none());
    assert!(parsed.cc().is_some());
    assert_eq!(parsed.attachment(0).unwrap().contents(), b"content");
    let reopened = fixture.sync.edit_outgoing(&draft.id).unwrap();
    assert!(fixture.sync.outbox().unwrap().is_empty());
    assert_eq!(reopened.bcc[0].address, "private@example.test");
    assert_eq!(reopened.asset_ids, draft.asset_ids);
}

#[tokio::test(start_paused = true)]
async fn clears_delivered_qq_mail_from_the_outbox_for_a_legacy_account() {
    use std::time::Duration;

    let fixture = Fixture::new();
    let (account_id, inbox) = fixture.account("qq");
    fixture.contact_incoming(&account_id, &inbox, "to@example.test", "QQ correspondent");
    let account = fixture.sync.accounts.get(&account_id).unwrap();
    assert!(account.settings.auto_saves_sent);
    let draft = Draft {
        id: Uuid::new_v4().to_string(),
        account_id,
        subject: "已投递的 QQ 邮件".into(),
        html: "<p>Test mail</p>".into(),
        to: vec![MailAddress {
            name: String::new(),
            address: "to@example.test".into(),
        }],
        cc: Vec::new(),
        bcc: Vec::new(),
        asset_ids: Vec::new(),
        in_reply_to: None,
        references: Vec::new(),
        signature_id: None,
        sender: None,
        signature_automatic: None,
        recipient_input: Default::default(),
        send_separately: false,
        signature_html: String::new(),
        kind: ComposeKind::New,
        updated_at: 0,
    };
    fixture.sync.queue_send(&draft).unwrap();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE outbox SET state='retry',smtp_accepted=1,next_attempt_at=unixepoch()+300
                 WHERE id=?1",
                [&draft.id],
            )?;
            Ok(())
        })
        .unwrap();
    crate::compose::recover_outbox(&fixture.database).unwrap();

    // The fixture has no credentials, so any SMTP or IMAP attempt would leave the row behind.
    let sync = fixture.sync.clone();
    let worker = tokio::spawn(async move {
        crate::compose::deliver_in_background(&sync, &account).await;
    });
    let finished = tokio::time::timeout(Duration::from_secs(5), async {
        while !fixture.sync.outbox().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await;
    worker.abort();
    finished.expect("an acknowledged QQ message should leave the outbox immediately");
    assert_eq!(
        contacts::find(&fixture.database, "to@example.test")
            .unwrap()
            .unwrap()
            .display_name,
        "QQ correspondent"
    );
}

fn contact_draft(account_id: &str) -> Draft {
    let recipient = |address: &str| MailAddress {
        name: "Outgoing label".into(),
        address: address.into(),
    };
    Draft {
        id: Uuid::new_v4().to_string(),
        account_id: account_id.into(),
        subject: "Contact exchange".into(),
        to: vec![recipient("to@example.test")],
        cc: vec![recipient("cc@example.test")],
        bcc: vec![recipient("bcc@example.test")],
        html: "<p>Reply</p>".into(),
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
    }
}

#[test]
fn smtp_acceptance_records_actual_to_cc_and_bcc_before_any_sent_copy_work() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    for (peer, name) in [
        ("to@example.test", "To sender"),
        ("cc@example.test", "Cc sender"),
        ("bcc@example.test", "Private sender"),
    ] {
        fixture.contact_incoming(&account, &inbox, peer, name);
    }
    let draft = contact_draft(&account);
    fixture.sync.queue_send(&draft).unwrap();
    for state in ["queued", "failed", "uncertain"] {
        fixture
            .database
            .with_connection(|db| {
                db.execute(
                    "UPDATE outbox SET state=?2 WHERE id=?1",
                    params![draft.id, state],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            directory(&fixture.database, &DirectoryQuery::default())
                .unwrap()
                .total,
            0
        );
    }
    assert_eq!(
        directory(
            &fixture.database,
            &DirectoryQuery {
                source: ContactSource::Mail,
                ..Default::default()
            }
        )
        .unwrap()
        .total,
        3
    );
    fixture.sync.record_smtp_acceptance(&draft.id).unwrap();
    assert_eq!(fixture.sync.outbox().unwrap().len(), 1);
    assert!(fixture.sync.outbox().unwrap()[0].smtp_accepted);
    for (peer, name) in [
        ("to@example.test", "To sender"),
        ("cc@example.test", "Cc sender"),
        ("bcc@example.test", "Private sender"),
    ] {
        assert_eq!(
            contacts::find(&fixture.database, peer)
                .unwrap()
                .unwrap()
                .display_name,
            name
        );
    }
    fixture
        .database
        .with_connection(|db| {
            assert_eq!(
                db.query_row(
                    "SELECT COUNT(*) FROM folders WHERE role='sent'",
                    [],
                    |row| row.get::<_, i64>(0)
                )?,
                0
            );
            Ok(())
        })
        .unwrap();
    let changes = || {
        fixture
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(event, CoreEvent::ContactsChanged))
            .count()
    };
    assert_eq!(changes(), 0);
    fixture.sync.record_smtp_acceptance(&draft.id).unwrap();
    assert_eq!(changes(), 0);
}

#[test]
fn contact_evidence_and_smtp_acceptance_commit_atomically() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    fixture.contact_incoming(&account, &inbox, "to@example.test", "Peer");
    let draft = contact_draft(&account);
    fixture.sync.queue_send(&draft).unwrap();
    fixture.database.with_connection(|db| {
        db.execute_batch("CREATE TRIGGER fail_evidence BEFORE INSERT ON correspondence_deliveries BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;")?;
        Ok(())
    }).unwrap();
    assert!(fixture.sync.record_smtp_acceptance(&draft.id).is_err());
    assert!(!fixture.sync.outbox().unwrap()[0].smtp_accepted);
    assert_eq!(fixture.sync.outbox().unwrap()[0].state, "queued");
    assert!(contacts::find(&fixture.database, "to@example.test")
        .unwrap()
        .is_some());
    assert!(!fixture
        .events
        .lock()
        .unwrap()
        .iter()
        .any(|event| matches!(event, CoreEvent::ContactsChanged)));
    fixture
        .database
        .with_connection(|db| {
            db.execute_batch("DROP TRIGGER fail_evidence")?;
            Ok(())
        })
        .unwrap();
    fixture.sync.record_smtp_acceptance(&draft.id).unwrap();
    assert!(fixture.sync.outbox().unwrap()[0].smtp_accepted);
    assert!(contacts::find(&fixture.database, "to@example.test")
        .unwrap()
        .is_some());
}

#[test]
fn synced_copy_keeps_locally_known_bcc_after_delivery_leaves_the_queue() {
    use contacts::correspondence::{self, Direction, MailScope};

    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    fixture.contact_incoming(&account, &inbox, "bcc@example.test", "Private sender");
    let draft = contact_draft(&account);
    fixture.sync.queue_send(&draft).unwrap();
    fixture.sync.record_smtp_acceptance(&draft.id).unwrap();
    let contact = contacts::find(&fixture.database, "bcc@example.test")
        .unwrap()
        .unwrap();
    let scope = MailScope {
        contact_id: contact.id.clone(),
        direction: Direction::Sent,
        unread_only: false,
        retained_read_ids: Vec::new(),
    };
    assert!(correspondence::messages(&fixture.database, &scope, 0, 10)
        .unwrap()
        .is_empty());
    assert_eq!(
        correspondence::history(&fixture.database, &contact.id)
            .unwrap()
            .contact
            .sent_count,
        0
    );

    let archive = Uuid::new_v4().to_string();
    let copy = Uuid::new_v4().to_string();
    fixture.database.with_connection(|db| {
        db.execute("DELETE FROM outbox WHERE id=?1", [&draft.id])?;
        db.execute("INSERT INTO folders(id,account_id,name,role) VALUES (?1,?2,'Archive','archive')",
            params![archive, account])?;
        db.execute("INSERT INTO messages(id,account_id,message_id_header,sender_address,date)
            SELECT ?1,id,?2,email,50 FROM accounts WHERE id=?3",
            params![copy, format!("{}@pipit.local", draft.id), account])?;
        db.execute("INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES (?1,?2,1,1)",
            params![copy, archive])?;
        correspondence::record(db, &copy)
    }).unwrap();
    let rows = correspondence::messages(&fixture.database, &scope, 0, 10).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, copy);
    assert_eq!(rows[0].folder_id.as_deref(), Some(archive.as_str()));
    assert_eq!(
        correspondence::history(&fixture.database, &contact.id)
            .unwrap()
            .contact
            .sent_count,
        1
    );
}

#[test]
fn sending_first_waits_for_a_later_incoming_envelope_in_the_same_account() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let draft = contact_draft(&account);
    fixture.sync.queue_send(&draft).unwrap();
    fixture.sync.record_smtp_acceptance(&draft.id).unwrap();
    assert_eq!(
        directory(&fixture.database, &DirectoryQuery::default())
            .unwrap()
            .total,
        0
    );
    fixture.contact_incoming(&account, &inbox, "TO@example.test", "Later sender");
    assert_eq!(
        contacts::find(&fixture.database, "to@example.test")
            .unwrap()
            .unwrap()
            .display_name,
        "Later sender"
    );
}

#[tokio::test(start_paused = true)]
async fn resumed_accepted_outbox_work_preserves_delivery_confirmation_while_sent_copy_is_pending() {
    use std::time::Duration;
    let fixture = Fixture::new();
    let (account_id, inbox) = fixture.account("generic");
    fixture.contact_incoming(
        &account_id,
        &inbox,
        "to@example.test",
        "Pending Sent sender",
    );
    let draft = contact_draft(&account_id);
    fixture.sync.queue_send(&draft).unwrap();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE outbox SET smtp_accepted=1,state='preparing' WHERE id=?1",
                [&draft.id],
            )?;
            Ok(())
        })
        .unwrap();
    crate::compose::recover_outbox(&fixture.database).unwrap();
    let sync = fixture.sync.clone();
    let account = sync.accounts.get(&account_id).unwrap();
    assert!(!account.settings.auto_saves_sent);
    let worker = tokio::spawn(async move {
        crate::compose::deliver_in_background(&sync, &account).await;
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let remembered = fixture
                .database
                .with_connection(|db| {
                    Ok(db.query_row(
                        "SELECT COUNT(*) FROM correspondence_deliveries WHERE account_id=?1",
                        [&account_id],
                        |row| row.get::<_, usize>(0),
                    )?)
                })
                .unwrap();
            if remembered == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("accepted work should remember delivery before trying to append Sent");
    worker.abort();
    assert_eq!(fixture.sync.outbox().unwrap().len(), 1);
    assert!(fixture.sync.outbox().unwrap()[0].smtp_accepted);
    assert_eq!(
        contacts::find(&fixture.database, "to@example.test")
            .unwrap()
            .unwrap()
            .display_name,
        "Pending Sent sender"
    );
}

#[tokio::test]
async fn bulk_selection_marks_a_whole_group_and_leaves_other_mail_unread() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("qq");
    let (other_account, other_inbox) = fixture.account("generic");
    let subject = "日报提醒";
    for _ in 0..521 {
        fixture.message(&account, &inbox, subject, false);
    }
    let other_group_member = fixture.message(&other_account, &other_inbox, subject, false);
    let other_subject = fixture.message(&account, &inbox, "每周报告", false);
    let request = MailListRequest {
        scope: MailListScope {
            view: MailView::Folder,
            folder_id: Some(inbox.clone()),
            filter: MailFilter::Unread,
            retained_read_ids: Vec::new(),
            group: Some(mailbox::SenderSubject {
                sender_address: "bills@example.test".into(),
                subject: subject.into(),
            }),
        },
        offset: 0,
        limit: 100,
    };
    assert_eq!(
        mailbox::messages(&fixture.database, &request)
            .unwrap()
            .len(),
        100
    );
    let matches = mailbox::selectable_messages(&fixture.database, &request.scope).unwrap();
    assert_eq!(matches.len(), 521);
    assert!(matches.iter().all(|message| !message.is_read
        && message
            .group_key
            .as_ref()
            .is_some_and(|key| key.subject == subject)));
    let mut ids: Vec<_> = matches.into_iter().map(|message| message.id).collect();
    ids.push(Uuid::new_v4().to_string());
    fixture
        .sync
        .mutate(&ids, &Mutation::Read { value: true }, Some(&inbox))
        .await
        .unwrap();
    assert!(
        mailbox::selectable_messages(&fixture.database, &request.scope)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        mailbox::inbox_counts(&fixture.database, Some(&inbox))
            .unwrap()
            .unread,
        1
    );
    assert!(
        !mailbox::headers(&fixture.database, &other_group_member)
            .unwrap()
            .summary
            .is_read
    );
    assert!(
        !mailbox::headers(&fixture.database, &other_subject)
            .unwrap()
            .summary
            .is_read
    );
    let queued = fixture
        .database
        .with_connection(|db| {
            Ok(db.query_row(
                "SELECT count(*) FROM pending_ops WHERE kind='read'",
                [],
                |row| row.get::<_, usize>(0),
            )?)
        })
        .unwrap();
    assert_eq!(queued, 521);
}

#[test]
fn groups_two_party_ongoing_reply_dialogues_including_sent_replies() {
    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let sent = Uuid::new_v4().to_string();
    fixture
        .database
        .with_connection(|db| {
            db.execute(
                "UPDATE accounts SET email='me@example.test' WHERE id=?1",
                [&account],
            )?;
            db.execute(
                "INSERT INTO folders(id,account_id,name,role,selectable) VALUES (?1,?2,'Sent','sent',1)",
                params![&sent, &account],
            )?;
            Ok(())
        })
        .unwrap();

    // 1. Alice sends initial email to me
    let m1 = fixture.message(&account, &inbox, "项目评审排期", false);
    // 2. Me replies to Alice (stored in Sent)
    let m2 = fixture.message(&account, &sent, "Re: 项目评审排期", false);
    // 3. Alice replies back to me (stored in Inbox)
    let m3 = fixture.message(&account, &inbox, "回复：项目评审排期", false);
    // 4. Separate three-party thread on another topic should NOT be merged as a two-party dialogue
    let m4 = fixture.message(&account, &inbox, "团队周会", false);
    let m5 = fixture.message(&account, &inbox, "Re: 团队周会", false);
    // 5. Same-sender continuous replies (Re: + Re: Re:) should also merge with the root topic
    let m6 = fixture.message(&account, &inbox, "接口联调", false);
    let m7 = fixture.message(&account, &inbox, "Re: 接口联调", false);
    let m8 = fixture.message(&account, &inbox, "Re: Re: 接口联调", false);

    fixture
        .database
        .with_connection(|db| {
            let to_me = r#"[{"name":"Me","address":"me@example.test"}]"#;
            let to_alice = r#"[{"name":"Alice","address":"alice@example.test"}]"#;
            let to_team = r#"[{"name":"Me","address":"me@example.test"},{"name":"Carol","address":"carol@example.test"}]"#;

            db.execute(
                "UPDATE messages SET date=100,sender_address='alice@example.test',to_json=?2,is_read=1 WHERE id=?1",
                params![&m1, to_me],
            )?;
            db.execute(
                "UPDATE messages SET date=200,sender_address='me@example.test',to_json=?2,is_read=1 WHERE id=?1",
                params![&m2, to_alice],
            )?;
            db.execute(
                "UPDATE messages SET date=300,sender_address='alice@example.test',to_json=?2,is_read=0 WHERE id=?1",
                params![&m3, to_me],
            )?;
            db.execute(
                "UPDATE messages SET date=150,sender_address='bob@example.test',to_json=?2,is_read=1 WHERE id=?1",
                params![&m4, to_team],
            )?;
            db.execute(
                "UPDATE messages SET date=160,sender_address='carol@example.test',to_json=?2,is_read=1 WHERE id=?1",
                params![&m5, to_team],
            )?;
            db.execute(
                "UPDATE messages SET date=400,sender_address='dev@example.test',to_json=?2,is_read=1 WHERE id=?1",
                params![&m6, to_team],
            )?;
            db.execute(
                "UPDATE messages SET date=410,sender_address='dev@example.test',to_json=?2,is_read=1 WHERE id=?1",
                params![&m7, to_team],
            )?;
            db.execute(
                "UPDATE messages SET date=420,sender_address='dev@example.test',to_json=?2,is_read=0 WHERE id=?1",
                params![&m8, to_team],
            )?;
            Ok(())
        })
        .unwrap();

    let mut request = MailListRequest {
        scope: MailListScope {
            view: MailView::Inbox,
            folder_id: None,
            filter: MailFilter::All,
            retained_read_ids: Vec::new(),
            group: None,
        },
        offset: 0,
        limit: 50,
    };

    let groups = mailbox::message_groups(&fixture.database, &request).unwrap();
    // Expect:
    // - m8 group ("接口联调", count=3, unread=1)
    // - m3 dialogue group (alice <-> me "项目评审排期", count=3 including m2 from Sent, unread=1)
    // - m5 single (carol)
    // - m4 single (bob)
    assert_eq!(groups.len(), 4);

    let dev_group = groups
        .iter()
        .find(|row| row.summary.id == m8)
        .unwrap()
        .group
        .as_ref()
        .unwrap();
    assert_eq!((dev_group.count, dev_group.unread), (3, 1));

    let dialogue_group = groups
        .iter()
        .find(|row| row.summary.id == m3)
        .unwrap()
        .group
        .as_ref()
        .unwrap();
    assert_eq!(
        dialogue_group.key.sender_address,
        "dialogue:alice@example.test|me@example.test"
    );
    assert_eq!(dialogue_group.key.subject, "项目评审排期");
    assert_eq!((dialogue_group.count, dialogue_group.unread), (3, 1));

    // Expanding the dialogue group returns all 3 messages (m3, m2, m1) in reverse chronological order
    request.scope.group = Some(dialogue_group.key.clone());
    let members = mailbox::messages(&fixture.database, &request).unwrap();
    let member_ids: Vec<_> = members.into_iter().map(|m| m.id).collect();
    assert_eq!(member_ids, vec![m3, m2, m1]);

    // Multi-party non-dialogue messages remain separate
    assert!(groups
        .iter()
        .find(|row| row.summary.id == m4)
        .unwrap()
        .group
        .is_none());
    assert!(groups
        .iter()
        .find(|row| row.summary.id == m5)
        .unwrap()
        .group
        .is_none());
}

#[test]
fn mail_and_correspondence_pages_report_exact_totals_across_offsets_and_filters() {
    use crate::contacts::correspondence::{self, Direction, MailScope};

    let fixture = Fixture::new();
    let (account, inbox) = fixture.account("generic");
    let mut ids = Vec::new();
    for index in 0..5 {
        let is_read = index % 2 == 1;
        let id = fixture.message(&account, &inbox, &format!("Item {index}"), false);
        let sender = if index < 2 {
            "repeat@example.test"
        } else {
            "other@example.test"
        };
        let subject = if index < 2 { "Daily Digest" } else { "Unique" };
        fixture
            .database
            .with_connection(|db| {
                db.execute(
                    "UPDATE messages SET sender_address=?2, subject=?3, date=?4, is_starred=?5, is_read=?6 WHERE id=?1",
                    params![
                        &id,
                        sender,
                        format!("{subject} {}", if index < 2 { 0 } else { index }),
                        1000 + index as i64,
                        i64::from(index == 0 || index == 4),
                        i64::from(is_read),
                    ],
                )?;
                correspondence::record(db, &id)
            })
            .unwrap();
        ids.push(id);
    }

    // Ungrouped paginated queries keep the full total constant across every page.
    let mut request = MailListRequest {
        scope: MailListScope {
            view: MailView::Inbox,
            folder_id: None,
            filter: MailFilter::All,
            retained_read_ids: Vec::new(),
            group: None,
        },
        offset: 0,
        limit: 2,
    };
    let page0 = mailbox::messages_page(&fixture.database, &request).unwrap();
    assert_eq!(page0.total, 5);
    assert_eq!(page0.rows.len(), 2);

    request.offset = 2;
    let page1 = mailbox::messages_page(&fixture.database, &request).unwrap();
    assert_eq!(page1.total, 5);
    assert_eq!(page1.rows.len(), 2);

    request.offset = 4;
    let page2 = mailbox::messages_page(&fixture.database, &request).unwrap();
    assert_eq!(page2.total, 5);
    assert_eq!(page2.rows.len(), 1);

    // Unread filter + retained read ID keeps total consistent across pages.
    request.scope.filter = MailFilter::Unread;
    request.scope.retained_read_ids = vec![ids[1].clone()];
    request.offset = 0;
    request.limit = 2;
    let unread_page = mailbox::messages_page(&fixture.database, &request).unwrap();
    assert_eq!(unread_page.total, 4);
    assert_eq!(unread_page.rows.len(), 2);

    // Starred filter reports exact starred count.
    request.scope.filter = MailFilter::Starred;
    request.scope.retained_read_ids.clear();
    request.offset = 0;
    request.limit = 1;
    let starred_page = mailbox::messages_page(&fixture.database, &request).unwrap();
    assert_eq!(starred_page.total, 2);
    assert_eq!(starred_page.rows.len(), 1);

    // Grouped page reports total collapsed threads (5 messages -> 4 rows), not raw message count.
    request.scope.filter = MailFilter::All;
    request.offset = 0;
    request.limit = 2;
    let grouped_page0 = mailbox::message_groups_page(&fixture.database, &request).unwrap();
    assert_eq!(grouped_page0.total, 4);
    assert_eq!(grouped_page0.rows.len(), 2);

    request.offset = 2;
    let grouped_page1 = mailbox::message_groups_page(&fixture.database, &request).unwrap();
    assert_eq!(grouped_page1.total, 4);
    assert_eq!(grouped_page1.rows.len(), 2);

    // Group member pagination reports exact group member count.
    let group_key = grouped_page1
        .rows
        .iter()
        .find_map(|row| row.group.as_ref().map(|group| group.key.clone()))
        .unwrap();
    request.scope.group = Some(group_key);
    request.offset = 0;
    request.limit = 1;
    let group_members_page = mailbox::messages_page(&fixture.database, &request).unwrap();
    assert_eq!(group_members_page.total, 2);
    assert_eq!(group_members_page.rows.len(), 1);

    // Correspondence pagination reports exact total across offsets.
    let contact = contacts::find(&fixture.database, "other@example.test")
        .unwrap()
        .unwrap();
    let corr_scope = MailScope {
        contact_id: contact.id,
        direction: Direction::Received,
        unread_only: false,
        retained_read_ids: Vec::new(),
    };
    let corr_page0 = correspondence::messages_page(&fixture.database, &corr_scope, 0, 2).unwrap();
    assert_eq!(corr_page0.total, 3);
    assert_eq!(corr_page0.rows.len(), 2);
    let corr_page1 = correspondence::messages_page(&fixture.database, &corr_scope, 2, 2).unwrap();
    assert_eq!(corr_page1.total, 3);
    assert_eq!(corr_page1.rows.len(), 1);
}
