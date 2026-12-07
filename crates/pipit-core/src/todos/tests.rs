use super::*;
use crate::todos::reminders::claim_on;
use chrono::NaiveDate;

const NOW: i64 = 1_800_000_000;

fn database() -> Database {
    let db = Database::open(":memory:").unwrap();
    seed_mail(&db);
    db
}

fn seed_mail(db: &Database) {
    db.with_connection(|db| {
        db.execute_batch(
            "INSERT INTO accounts (id,display_name,email,username,provider,auth_type,
                imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
             VALUES ('account','Test','me@example.test','me','generic','password','imap.example.test',
                993,'tls','smtp.example.test',465,'tls');
             INSERT INTO messages (id,account_id,subject,date) VALUES ('mail','account','Original subject',0);
             INSERT INTO folders (id,account_id,name,role) VALUES
                ('inbox','account','INBOX','inbox'),('archive','account','Archive','archive');
             INSERT INTO message_folders (message_id,folder_id,uid,uidvalidity) VALUES ('mail','inbox',1,1);",
        )?;
        Ok(())
    })
    .unwrap();
}

fn fields(title: &str, mode: ReminderMode) -> TodoFields {
    TodoFields {
        title: title.into(),
        details: None,
        deadline_date: None,
        deadline_at: None,
        reminder_mode: mode,
        custom_reminder_at: None,
        rearm_reminder: false,
    }
}

#[test]
fn pending_count_tracks_creation_completion_restoration_and_deletion() {
    let db = database();
    assert_eq!(count_pending(&db).unwrap(), 0);
    let input = fields("Pending todo", ReminderMode::Off);
    let id = save_for_message(&db, "mail", &input, NOW).unwrap();
    assert_eq!(save_for_message(&db, "mail", &input, NOW).unwrap(), id);
    assert_eq!(count_pending(&db).unwrap(), 1);

    set_completed(&db, &id, true, NOW).unwrap();
    assert_eq!(count_pending(&db).unwrap(), 0);
    set_completed(&db, &id, false, NOW).unwrap();
    assert_eq!(count_pending(&db).unwrap(), 1);
    delete(&db, &id).unwrap();
    assert_eq!(count_pending(&db).unwrap(), 0);
}

#[test]
fn creates_one_todo_per_mail_and_keeps_edits_and_link_across_reopen() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("mail.db");
    let db = Database::open(&file).unwrap();
    seed_mail(&db);
    db.with_connection(|db| {
        db.execute_batch(
            "DROP TABLE email_todos; DELETE FROM schema_migrations WHERE version>=17;",
        )?;
        Ok(())
    })
    .unwrap();
    drop(db);

    let db = Database::open(&file).unwrap();
    assert!(list(&db).unwrap().is_empty());
    let original = TodoFields {
        details: Some("Send a **signed PDF**.\nKeep a copy.".into()),
        deadline_at: Some(NOW + SIX_HOURS + 100),
        ..fields("Return the contract", ReminderMode::Relative)
    };
    let id = save_for_message(&db, "mail", &original, NOW).unwrap();
    let saved = db
        .with_connection(|connection| find(connection, &id))
        .unwrap();
    assert_eq!(saved.title, "Return the contract");
    assert_eq!(
        saved.details.as_deref(),
        Some("Send a **signed PDF**.\nKeep a copy.")
    );
    assert_eq!(saved.deadline_at, Some(NOW + SIX_HOURS + 100));
    assert_eq!(saved.reminder_at, Some(NOW + 100));
    edit(&db, &id, &fields("Updated", ReminderMode::Off), NOW).unwrap();
    set_completed(&db, &id, true, NOW).unwrap();
    assert_eq!(
        save_for_message(
            &db,
            "mail",
            &fields("Refreshed summary", ReminderMode::Off),
            NOW + 20
        )
        .unwrap(),
        id
    );
    assert_eq!(source(&db, &id).unwrap().unwrap().folder_id, "inbox");

    db.with_connection(|db| {
        db.execute_batch(
            "UPDATE messages SET move_from='inbox', move_to='archive' WHERE id='mail'",
        )?;
        Ok(())
    })
    .unwrap();
    assert_eq!(source(&db, &id).unwrap().unwrap().folder_id, "archive");
    db.with_connection(|db| {
        db.execute_batch(
            "DELETE FROM message_folders WHERE message_id='mail';
             INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES ('mail','archive',1,1);
             UPDATE messages SET move_to=NULL,move_from=NULL WHERE id='mail';",
        )?;
        Ok(())
    }).unwrap();
    assert_eq!(source(&db, &id).unwrap().unwrap().folder_id, "archive");
    db.with_connection(|db| {
        db.execute("DELETE FROM accounts WHERE id='account'", [])?;
        Ok(())
    })
    .unwrap();
    assert_eq!(
        save_for_message(
            &db,
            "mail",
            &fields("Another summary", ReminderMode::Off),
            NOW + 25
        )
        .unwrap(),
        id
    );
    drop(db);

    let db = Database::open(&file).unwrap();
    let items = list(&db).unwrap();
    assert_eq!(items.len(), 1);
    let restored = items.iter().find(|todo| todo.id == id).unwrap();
    assert_eq!(restored.title, "Updated");
    assert_eq!(restored.completed_at, Some(NOW));
    assert_eq!(restored.source_subject, "Original subject");
    assert!(source(&db, &id).unwrap().is_none());
    set_completed(&db, &id, false, NOW + 30).unwrap();
    delete(&db, &id).unwrap();
    assert!(list(&db).unwrap().is_empty());
}

#[test]
fn upgrades_existing_todos_and_preserves_edited_details_across_reopen_and_deduplication() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("mail.db");
    let db = Database::open(&file).unwrap();
    seed_mail(&db);
    let id = "legacy-contract";
    db.with_connection(|db| {
        db.execute_batch(
            "ALTER TABLE email_todos DROP COLUMN details;
             DELETE FROM schema_migrations WHERE version=18;",
        )?;
        db.execute(
            "INSERT INTO email_todos (id,message_id,source_subject,action_excerpt,action_fingerprint,
                title,reminder_mode,reminder_at,created_at,completed_at) VALUES
                ('legacy-invoice','mail','Original subject','Submit the invoice',X'02','Invoice','off',NULL,?2,?2),
                (?1,'mail','Original subject','Return the signed contract',X'01','Contract','custom',?3,?2,NULL)",
            params![id, NOW, NOW + 300],
        )?;
        Ok(())
    })
    .unwrap();
    drop(db);

    let db = Database::open(&file).unwrap();
    let items = list(&db).unwrap();
    assert_eq!(items.len(), 2);
    let legacy = items.iter().find(|todo| todo.id == id).unwrap();
    assert_eq!(legacy.title, "Contract");
    assert_eq!(legacy.details, None);
    assert_eq!(legacy.action_excerpt, "Return the signed contract");
    assert_eq!(legacy.reminder_at, Some(NOW + 300));

    let mut updated = fields("Return contract", ReminderMode::Custom);
    updated.custom_reminder_at = legacy.reminder_at;
    updated.details = Some(" Send the signed PDF.\nKeep a copy. ".into());
    edit(&db, id, &updated, NOW + 10).unwrap();
    drop(db);

    let db = Database::open(&file).unwrap();
    assert_eq!(
        save_for_message(
            &db,
            "mail",
            &fields("Refreshed summary", ReminderMode::Off),
            NOW + 20
        )
        .unwrap(),
        id
    );
    let items = list(&db).unwrap();
    assert_eq!(items.len(), 2);
    let item = items.iter().find(|todo| todo.id == id).unwrap();
    assert_eq!(item.title, "Return contract");
    assert_eq!(
        item.details.as_deref(),
        Some("Send the signed PDF.\nKeep a copy.")
    );
    assert_eq!(item.reminder_at, Some(NOW + 300));

    updated.details = Some(" \n ".into());
    edit(&db, id, &updated, NOW + 30).unwrap();
    drop(db);
    let db = Database::open(&file).unwrap();
    let item = list(&db)
        .unwrap()
        .into_iter()
        .find(|todo| todo.id == id)
        .unwrap();
    assert_eq!(item.details, None);
}

#[test]
fn failed_insert_can_retry_and_concurrent_writes_return_the_same_todo() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("mail.db");
    let db = Database::open(&file).unwrap();
    seed_mail(&db);
    db.with_connection(|db| {
        db.execute_batch(
            "CREATE TRIGGER fail_todo BEFORE INSERT ON email_todos
             WHEN NEW.title='Invoice' BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;",
        )?;
        Ok(())
    })
    .unwrap();
    let invoice = fields("Invoice", ReminderMode::Off);
    assert!(save_for_message(&db, "mail", &invoice, NOW).is_err());
    assert!(list(&db).unwrap().is_empty());
    db.with_connection(|db| {
        db.execute_batch("DROP TRIGGER fail_todo")?;
        Ok(())
    })
    .unwrap();
    let other = Database::open(&file).unwrap();
    let id = std::thread::scope(|scope| {
        let first = scope.spawn(|| save_for_message(&db, "mail", &invoice, NOW).unwrap());
        let second = scope.spawn(|| {
            save_for_message(&other, "mail", &fields("Changed", ReminderMode::Off), NOW).unwrap()
        });
        let id = first.join().unwrap();
        assert_eq!(id, second.join().unwrap());
        id
    });
    let items = list(&db).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, id);
}

#[test]
fn validates_deadlines_and_computes_reminder_modes_at_confirmation() {
    let mut input = fields("Task", ReminderMode::Relative);
    assert!(time::schedule(&input, None, NOW).is_err());
    input.deadline_at = Some(NOW + SIX_HOURS + 1);
    assert_eq!(time::schedule(&input, None, NOW).unwrap().at, Some(NOW + 1));
    input.deadline_at = Some(NOW + SIX_HOURS);
    assert_eq!(time::schedule(&input, None, NOW).unwrap().at, Some(NOW));
    input.deadline_at = Some(NOW);
    let expired = time::schedule(&input, None, NOW).unwrap();
    assert_eq!(expired.mode, ReminderMode::Off);
    assert_eq!(expired.at, None);
    input.deadline_at = None;
    input.deadline_date = Some("2026-02-29".into());
    assert!(time::validate(&input).is_err());
    input.deadline_date = Some("2028-02-29".into());
    input.reminder_mode = ReminderMode::Custom;
    input.custom_reminder_at = Some(NOW);
    assert!(time::schedule(&input, None, NOW).is_err());
    input.custom_reminder_at = Some(NOW + 3);
    time::validate(&input).unwrap();
    assert_eq!(time::schedule(&input, None, NOW).unwrap().at, Some(NOW + 3));
}

fn custom(deadline_date: Option<&str>, deadline_at: Option<i64>, reminder: i64) -> TodoFields {
    TodoFields {
        deadline_date: deadline_date.map(str::to_owned),
        deadline_at,
        custom_reminder_at: Some(reminder),
        ..fields("Follow up", ReminderMode::Custom)
    }
}

fn schedule_followup(db: &Database, message_id: &str, fields: TodoFields) -> String {
    db.with_connection(|connection| {
        connection.execute(
            "INSERT INTO messages (id,account_id,subject,date) VALUES (?1,'account','Source email',0)",
            [message_id],
        )?;
        Ok(())
    }).unwrap();
    save_for_message(db, message_id, &fields, NOW).unwrap()
}

fn claim(db: &Database, now: i64, catch_up_before: i64, today: &str) -> ReminderClaim {
    claim_on(
        db,
        now,
        today.parse::<NaiveDate>().unwrap(),
        catch_up_before,
        true,
    )
    .unwrap()
}

#[test]
fn catch_up_uses_local_date_boundary_and_keeps_live_custom_followups() {
    let today = "2027-01-15";
    let tomorrow = "2027-01-16";
    let db = database();
    schedule_followup(&db, "date-today", custom(Some(today), None, NOW + 11));
    schedule_followup(&db, "undated", custom(None, None, NOW + 12));
    schedule_followup(&db, "past-exact", custom(None, Some(NOW + 20), NOW + 13));
    schedule_followup(&db, "live-followup", custom(Some(today), None, NOW + 60));
    assert!(matches!(
        claim(&db, NOW + 30, NOW + 30, today),
        ReminderClaim::Ready(_)
    ));
    assert!(matches!(
        claim(&db, NOW + 30, NOW + 30, today),
        ReminderClaim::Ready(_)
    ));
    assert!(matches!(
        claim(&db, NOW + 30, NOW + 30, today),
        ReminderClaim::Missed
    ));
    assert!(matches!(
        claim(&db, NOW + 60, NOW + 30, tomorrow),
        ReminderClaim::Ready(_)
    ));
    assert!(matches!(
        claim(&db, NOW + 60, NOW + 30, tomorrow),
        ReminderClaim::Idle
    ));

    schedule_followup(&db, "missed-midnight", custom(Some(today), None, NOW + 70));
    assert!(matches!(
        claim(&db, NOW + 80, NOW + 80, tomorrow),
        ReminderClaim::Missed
    ));
}

#[test]
fn claims_survive_restart_and_edits_or_completion_respect_current_schedule() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("mail.db");
    let db = Database::open(&file).unwrap();
    seed_mail(&db);
    let today = "2027-01-15";
    let id = schedule_followup(&db, "followup", custom(None, None, NOW + 10));
    set_completed(&db, &id, true, NOW + 4).unwrap();
    assert_eq!(next_reminder(&db).unwrap(), None);
    set_completed(&db, &id, false, NOW + 5).unwrap();
    assert_eq!(next_reminder(&db).unwrap(), Some(NOW + 10));

    let moved = custom(None, Some(NOW + 12), NOW + 17);
    edit(&db, &id, &moved, NOW + 7).unwrap();
    assert!(matches!(
        claim(&db, NOW + 10, NOW, today),
        ReminderClaim::Idle
    ));
    let ReminderClaim::Ready(reminder) = claim(&db, NOW + 17, NOW, today) else {
        panic!("expected current schedule")
    };
    assert_eq!(reminder.todo_id, id);
    drop(db);

    let db = Database::open(&file).unwrap();
    assert!(matches!(
        claim(&db, NOW + 21, NOW + 21, today),
        ReminderClaim::Idle
    ));
    let renamed = TodoFields {
        title: "New title".into(),
        ..moved
    };
    edit(&db, &id, &renamed, NOW + 22).unwrap();
    assert_eq!(next_reminder(&db).unwrap(), None);

    edit(&db, &id, &custom(None, None, NOW + 50), NOW + 30).unwrap();
    record_delivery_failure(&db, &reminder, DeliveryFailure::Denied).unwrap();
    assert_eq!(list(&db).unwrap()[0].reminder_status, None);
    set_completed(&db, &id, true, NOW + 50).unwrap();
    assert!(matches!(
        claim(&db, NOW + 50, NOW, today),
        ReminderClaim::Idle
    ));
    set_completed(&db, &id, false, NOW + 60).unwrap();
    assert_eq!(
        list(&db).unwrap()[0].reminder_status.as_deref(),
        Some("missed")
    );
    assert!(matches!(
        claim(&db, NOW + 60, NOW, today),
        ReminderClaim::Idle
    ));

    edit(&db, &id, &custom(None, None, NOW + 90), NOW + 60).unwrap();
    edit(&db, &id, &fields("Turned off", ReminderMode::Off), NOW + 65).unwrap();
    assert!(matches!(
        claim(&db, NOW + 90, NOW, today),
        ReminderClaim::Idle
    ));
}
