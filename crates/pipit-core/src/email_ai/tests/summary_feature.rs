use super::*;
use crate::{
    rules::{self, Action, Condition, Field, MatchMode, Operator, Rule},
    todos::{self, ReminderMode, TodoFields},
};
use chrono::{Days, Local, Utc};
use rusqlite::params;

const DIGEST: &str =
    r#"{"category":"important","title":"Send the report","details":null,"deadline_excerpt":null}"#;

fn digest(title: &str) -> EmailSummary {
    EmailSummary {
        category: DigestCategory::Important,
        title: title.into(),
        details: Some("Private details".into()),
        deadline_date: Some("2026-12-31".into()),
        deadline_at: None,
        source_excerpted: false,
    }
}

fn arranged_mail() -> (tempfile::TempDir, Arc<MailSync>, String, String) {
    let (temp, mail, id) = cached_mail(b"Subject: Source subject\r\n\r\nSource body");
    let account = mail
        .database
        .with_connection(|db| {
            let account: String = db.query_row(
                "SELECT account_id FROM messages WHERE id=?1",
                [&id],
                |row| row.get(0),
            )?;
            db.execute(
                "INSERT INTO folders(id,account_id,name,role) VALUES
            ('inbox',?1,'INBOX','inbox'),('archive',?1,'Archive','archive')",
                [&account],
            )?;
            db.execute(
                "INSERT INTO message_folders(message_id,folder_id,uidvalidity,uid)
            VALUES (?1,'inbox',1,1)",
                [&id],
            )?;
            db.execute("UPDATE messages SET date=unixepoch() WHERE id=?1", [&id])?;
            Ok(account)
        })
        .unwrap();
    (temp, mail, id, account)
}

fn insert_mail(
    mail: &MailSync,
    account: &str,
    subject: &str,
    date: i64,
    raw: Option<&[u8]>,
) -> String {
    let id = uuid::Uuid::new_v4().to_string();
    mail.database.with_connection(|db| {
        db.execute("INSERT INTO messages(id,account_id,subject,date) VALUES (?1,?2,?3,?4)",
            params![id, account, subject, date])?;
        db.execute("INSERT INTO message_folders(message_id,folder_id,uidvalidity,uid)
             SELECT ?1,'inbox',1,COALESCE(max(uid),0)+1 FROM message_folders WHERE folder_id='inbox'", [&id])?;
        Ok(())
    }).unwrap();
    if let Some(raw) = raw {
        let stored = mail.blobs.store_eml(account, &id, "2026-12", raw).unwrap();
        mail.blobs.link_eml(&id, &stored).unwrap();
    }
    id
}

fn today_filter() -> SummaryFilter {
    SummaryFilter {
        window: SummaryWindow::Today,
        unread_only: false,
        account_id: None,
    }
}

#[test]
fn digest_migration_persists_overwrites_cascades_and_clears() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id, account) = arranged_mail();
    let another = insert_mail(&mail, &account, "Another", Utc::now().timestamp(), None);
    let original = digest("First result");
    digests::save(&mail.database, &id, &original, TargetLanguage::English).unwrap();
    let initial = ai.get_digest(&mail, &id).unwrap().unwrap();
    assert_eq!(initial.summary, original);
    assert_eq!(initial.target_language, "en");
    let updated = digest("Replacement");
    digests::save(
        &mail.database,
        &id,
        &updated,
        TargetLanguage::TraditionalChinese,
    )
    .unwrap();
    let stored = ai.get_digest(&mail, &id).unwrap().unwrap();
    assert_eq!(stored.created_at, initial.created_at);
    assert_eq!(stored.summary, updated);
    assert_eq!(stored.target_language, "zh_tw");
    digests::save(&mail.database, &another, &original, TargetLanguage::English).unwrap();
    mail.database
        .with_connection(|db| {
            db.execute(
                "INSERT INTO email_ai_digest_jobs(message_id,scope_since) VALUES (?1,1)",
                [&another],
            )?;
            db.execute("DELETE FROM messages WHERE id=?1", [&another])?;
            let jobs: u64 =
                db.query_row("SELECT count(*) FROM email_ai_digest_jobs", [], |row| {
                    row.get(0)
                })?;
            assert_eq!(jobs, 0);
            Ok(())
        })
        .unwrap();
    assert!(ai.get_digest(&mail, &another).unwrap().is_none());
    assert_eq!(ai.digest_count(&mail).unwrap(), 1);
    assert_eq!(ai.clear_digests(&mail).unwrap(), 1);
    assert_eq!(ai.digest_count(&mail).unwrap(), 0);
    assert!(ai.get_digest(&mail, &id).unwrap().is_none());
}

#[test]
fn summary_queries_effective_inbox_and_local_dates_and_joins_live_state() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id, account) = arranged_mail();
    let today = Local::now().date_naive();
    let day = |ago| today.checked_sub_days(Days::new(ago)).unwrap().to_string();
    let yesterday = date_windows::custom_window(&day(1), &day(1)).unwrap();
    let boundary = insert_mail(&mail, &account, "At start", yesterday.0, None);
    let before = insert_mail(&mail, &account, "Before start", yesterday.0 - 1, None);
    let deleted = insert_mail(&mail, &account, "Deleted", yesterday.1 - 1, None);
    let moved = insert_mail(&mail, &account, "Moved", yesterday.1 - 1, None);
    let mirrored = insert_mail(&mail, &account, "Mirrored", yesterday.1 - 1, None);
    mail.database.with_connection(|db| {
        db.execute("UPDATE messages SET is_read=1 WHERE id=?1", [&boundary])?;
        db.execute("UPDATE messages SET is_deleted=1 WHERE id=?1", [&deleted])?;
        db.execute("UPDATE messages SET move_from='inbox',move_to='archive' WHERE id=?1", [&moved])?;
        db.execute("UPDATE messages SET message_id_header='mirror@draft.pipit.local' WHERE id=?1", [&mirrored])?;
        db.execute("INSERT INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision,uidvalidity,uid)
            VALUES ('mirror@draft.pipit.local','draft',?1,'inbox',1,1,120)", [&account])?;
        Ok(())
    }).unwrap();
    digests::save(
        &mail.database,
        &boundary,
        &digest("Existing"),
        TargetLanguage::English,
    )
    .unwrap();
    let todo = todos::save_for_message(
        &mail.database,
        &boundary,
        &TodoFields {
            title: "Follow up".into(),
            details: None,
            deadline_date: None,
            deadline_at: None,
            reminder_mode: ReminderMode::Off,
            custom_reminder_at: None,
            rearm_reminder: false,
        },
        Utc::now().timestamp(),
    )
    .unwrap();
    let mut filter = SummaryFilter {
        window: SummaryWindow::DateRange {
            start_date: day(1),
            end_date: day(1),
        },
        unread_only: false,
        account_id: Some(account),
    };
    let matching = ai.query_summary(&mail, &filter).unwrap();
    assert_eq!(matching.len(), 1);
    assert_eq!(matching[0].message_id, boundary);
    assert_eq!(matching[0].todo_id.as_deref(), Some(todo.as_str()));
    assert_eq!(matching[0].digest.as_ref().unwrap().title, "Existing");
    filter.unread_only = true;
    assert!(ai.query_summary(&mail, &filter).unwrap().is_empty());
    filter.window = SummaryWindow::RecentDays { days: 3 };
    let matching = ai.query_summary(&mail, &filter).unwrap();
    assert_eq!(
        matching
            .iter()
            .map(|item| &item.message_id)
            .collect::<Vec<_>>(),
        [&id, &before]
    );
    filter.account_id = Some("disabled-or-missing".into());
    assert!(ai.query_summary(&mail, &filter).unwrap().is_empty());
    filter.window = SummaryWindow::DateRange {
        start_date: day(0),
        end_date: day(1),
    };
    assert!(ai.query_summary(&mail, &filter).is_err());
}

#[tokio::test]
async fn foreground_promotes_a_queued_background_digest_and_shares_one_request() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id, _) = arranged_mail();
    let (endpoint, captured, server) =
        mock_service("200 OK", completion(DIGEST), "", ready(()), true).await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    ai.select_features(selection(false, true)).unwrap();
    ai.select_scheduling(SchedulingSelection {
        request_mode: RequestMode::Queue,
        max_concurrency: 5,
    })
    .unwrap();
    let settings = ai
        .select_auto_digest(
            &mail,
            AutoDigestSelection {
                enabled: true,
                scope: AutoDigestScope::NewOnly,
                confirmed: false,
            },
        )
        .unwrap();
    let blocker = ai.scheduler.acquire(Priority::ConnectionTest).await;
    let older = ai.scheduler.enqueue(Priority::Background);
    let mut background = ai.request_digest(
        &mail,
        &id,
        &settings.summarization_version,
        DigestOptions {
            priority: Priority::Background,
            fetch_missing: false,
            inbox_only: true,
            regenerate: false,
            background_since: settings.auto_digest_since,
        },
    );
    assert!(futures_util::poll!(Box::pin(background.result())).is_pending());
    let foreground = ai.generate(
        &mail,
        &id,
        EmailAiAction::Summarize,
        &settings.summarization_version,
    );
    let mut foreground = std::pin::pin!(foreground);
    assert!(futures_util::poll!(&mut foreground).is_pending());
    drop(blocker);
    assert!(futures_util::poll!(Box::pin(older.wait())).is_pending());
    let (queued, manual) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(background.result(), foreground)
    })
    .await
    .unwrap();
    assert!(queued.is_ok() && manual.is_ok());
    assert!(captured.await.unwrap().body["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("category"));
    assert_eq!(ai.digest_count(&mail).unwrap(), 1);
    server.await.unwrap();
}

#[tokio::test]
async fn auto_digest_waits_for_rules_and_pauses_on_quota_until_resumed() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, remaining, account) = arranged_mail();
    let now = Utc::now().timestamp();
    let moved = insert_mail(
        &mail,
        &account,
        "Move me",
        now,
        Some(b"Subject: Move me\r\n\r\nBody"),
    );
    let uncached = insert_mail(&mail, &account, "Uncached", now, None);
    let historical = insert_mail(&mail, &account, "Before opt-in", now, None);
    rules::save(
        &mail.database,
        Rule {
            id: String::new(),
            name: "Archive rule".into(),
            enabled: true,
            priority: 0,
            match_mode: MatchMode::All,
            conditions: vec![Condition {
                field: Field::Subject,
                operator: Operator::Equals,
                value: "Move me".into(),
            }],
            actions: vec![Action::Move {
                folder_id: "archive".into(),
            }],
        },
    )
    .unwrap();
    let (endpoint, first, failed_server) = mock_service(
        "429 Too Many Requests",
        r#"{"error":{"code":"insufficient_quota"}}"#.into(),
        "",
        ready(()),
        true,
    )
    .await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    ai.select_features(selection(false, true)).unwrap();
    let scope = AutoDigestScope::RecentDays { days: 7 };
    assert_eq!(
        ai.preview_auto_digest_scope(&mail, &scope).unwrap().pending,
        4
    );
    assert_eq!(
        ai.preview_auto_digest_scope(&mail, &scope)
            .unwrap()
            .without_body,
        2
    );
    assert!(ai
        .select_auto_digest(
            &mail,
            AutoDigestSelection {
                enabled: true,
                scope,
                confirmed: false
            }
        )
        .is_err());
    ai.attach_auto_digests(&mail);
    let enabled = ai
        .select_auto_digest(
            &mail,
            AutoDigestSelection {
                enabled: true,
                scope: AutoDigestScope::NewOnly,
                confirmed: false,
            },
        )
        .unwrap();
    let since = enabled.auto_digest_since.unwrap();
    mail.database
        .with_connection(|db| {
            for (id, at) in [
                (&remaining, since + 1),
                (&moved, since + 1),
                (&uncached, since + 1),
                (&historical, since - 1),
            ] {
                db.execute(
                    "UPDATE messages SET is_arrival=1,ai_arrived_at=?2 WHERE id=?1",
                    params![id, at],
                )?;
            }
            Ok(())
        })
        .unwrap();
    mail.process_arrivals(&account).unwrap();
    mail.database.with_connection(|db| {
        let mut statement = db.prepare("SELECT m.subject FROM email_ai_digest_jobs j JOIN messages m ON m.id=j.message_id ORDER BY m.subject")?;
        let jobs = statement.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(jobs, ["Database preview", "Uncached"]);
        Ok(())
    }).unwrap();
    let worker = tokio::spawn(ai.clone().run_auto_digests(mail.clone()));
    tokio::time::timeout(Duration::from_secs(5), first)
        .await
        .unwrap()
        .unwrap();
    wait_until(|| ai.settings().unwrap().auto_digest_error.is_some()).await;
    assert!(ai
        .settings()
        .unwrap()
        .auto_digest_error
        .unwrap()
        .contains("额度"));
    assert!(ai.get_digest(&mail, &remaining).unwrap().is_none());

    let (endpoint, second, healthy_server) =
        mock_service("200 OK", completion(DIGEST), "", ready(()), true).await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    assert!(ai.settings().unwrap().auto_digest_error.is_some());
    ai.resume_auto_digests().unwrap();
    tokio::time::timeout(Duration::from_secs(5), second)
        .await
        .unwrap()
        .unwrap();
    wait_until(|| ai.get_digest(&mail, &remaining).unwrap().is_some()).await;
    assert!(ai.get_digest(&mail, &uncached).unwrap().is_none());
    assert!(!ai.select_model(None).unwrap().auto_digest_enabled);
    worker.abort();
    failed_server.await.unwrap();
    healthy_server.await.unwrap();
}

async fn wait_until(mut condition: impl FnMut() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn batch_streams_fetch_failures_and_keeps_completed_digest_after_cancelling() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, cached, account) = arranged_mail();
    let now = Utc::now().timestamp();
    let fetch_failed = insert_mail(&mail, &account, "Fetch fails", now, None);
    let remaining = insert_mail(
        &mail,
        &account,
        "Do not start",
        now,
        Some(b"Subject: Later\r\n\r\nBody"),
    );
    mail.database
        .with_connection(|db| {
            let (first, _) = date_windows::recent_window(Local::now(), 1)?;
            db.execute(
                "UPDATE messages SET date=max(?3,?2-1) WHERE id=?1",
                params![cached, now, first],
            )?;
            db.execute(
                "UPDATE messages SET date=max(?3,?2-2) WHERE id=?1",
                params![remaining, now, first],
            )?;
            Ok(())
        })
        .unwrap();
    let (release, gate) = oneshot::channel();
    let (endpoint, captured, server) = mock_service(
        "200 OK",
        completion(DIGEST),
        "",
        async move { gate.await.unwrap() },
        true,
    )
    .await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    let settings = ai.select_features(selection(false, true)).unwrap();
    let run_id = uuid::Uuid::new_v4().to_string();
    let (send, mut updates) = mpsc::unbounded_channel();
    let run = {
        let ai = ai.clone();
        let mail = mail.clone();
        let run_id = run_id.clone();
        tokio::spawn(async move {
            ai.run_summary(
                &mail,
                &today_filter(),
                &run_id,
                &settings.summarization_version,
                false,
                |update| {
                    send.send(update).unwrap();
                    Ok(())
                },
            )
            .await
        })
    };
    let failure = tokio::time::timeout(Duration::from_secs(5), async {
        assert!(matches!(
            updates.recv().await,
            Some(SummaryProgress::Started { total: 3 })
        ));
        updates.recv().await.unwrap()
    })
    .await
    .unwrap();
    assert!(
        matches!(failure, SummaryProgress::Item { message_id, error: Some(_), .. } if message_id == fetch_failed)
    );
    tokio::time::timeout(Duration::from_secs(5), captured)
        .await
        .unwrap()
        .unwrap();
    ai.cancel_summary(&run_id);
    release.send(()).unwrap();
    assert!(run.await.unwrap().unwrap().cancelled);
    assert!(
        matches!(updates.recv().await, Some(SummaryProgress::Item { message_id, digest: Some(_), .. }) if message_id == cached)
    );
    assert!(updates.recv().await.is_none());
    assert!(ai.get_digest(&mail, &cached).unwrap().is_some());
    assert!(ai.get_digest(&mail, &remaining).unwrap().is_none());
    server.await.unwrap();
}

#[tokio::test]
async fn overview_sends_only_digest_titles_categories_and_deadlines() {
    let (_temp, _, ai) = fixture();
    let (_mail_temp, mail, id, account) = arranged_mail();
    digests::save(
        &mail.database,
        &id,
        &digest("Existing digest title"),
        TargetLanguage::English,
    )
    .unwrap();
    let notice = insert_mail(
        &mail,
        &account,
        "Notification subject",
        Utc::now().timestamp(),
        None,
    );
    digests::save(
        &mail.database,
        &notice,
        &EmailSummary {
            category: DigestCategory::Notification,
            deadline_date: None,
            ..digest("Service update")
        },
        TargetLanguage::English,
    )
    .unwrap();
    let (endpoint, captured, server) = mock_service(
        "200 OK",
        completion("```json\n[\
            {\"category\":\"notification\",\"highlights\":[\"Service update.\"]},\
            {\"category\":\"important\",\"highlights\":[\" Existing digest title is due December 31. \"]}\
            ]\n```"),
        "",
        ready(()),
        true,
    )
    .await;
    ai.save_provider(draft(None, &endpoint, CredentialUpdate::Remove))
        .unwrap();
    let settings = ai.select_features(selection(false, true)).unwrap();
    let run_id = uuid::Uuid::new_v4().to_string();
    let sections = ai
        .generate_summary_overview(
            &mail,
            &today_filter(),
            &run_id,
            &settings.summarization_version,
            || Ok(()),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0].category, DigestCategory::Notification);
    assert_eq!(sections[0].highlights, ["Service update."]);
    assert_eq!(sections[1].category, DigestCategory::Important);
    assert_eq!(
        sections[1].highlights,
        ["Existing digest title is due December 31."]
    );
    let request = captured.await.unwrap();
    let input = serde_json::from_str::<serde_json::Value>(
        request.body["messages"][1]["content"].as_str().unwrap(),
    )
    .unwrap();
    let entries = input.as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.contains(&serde_json::json!({
        "category": "important", "title": "Existing digest title", "deadline": "2026-12-31"
    })));
    assert!(entries.contains(&serde_json::json!({
        "category": "notification", "title": "Service update", "deadline": null
    })));
    server.await.unwrap();
}
