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
        deadline_date: None,
        deadline_at: None,
        reminder_mode: mode,
        custom_reminder_at: None,
        rearm_reminder: false,
    }
}

fn item(action: &str, fields: TodoFields) -> TodoSelection {
    TodoSelection {
        action_excerpt: action.into(),
        fields,
    }
}

#[test]
fn upgrade_and_reopen_keep_todos_independent_of_mail_and_dedupe_across_completion() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("mail.db");
    let db = Database::open(&file).unwrap();
    seed_mail(&db);
    db.with_connection(|db| {
        db.execute_batch(
            "DROP TABLE email_todos; DELETE FROM schema_migrations WHERE version=17;",
        )?;
        Ok(())
    })
    .unwrap();
    drop(db);

    let db = Database::open(&file).unwrap();
    assert!(list(&db).unwrap().is_empty());
    save_batch(
        &db,
        "mail",
        &[
            item(
                "Return   the contract",
                fields("Contract", ReminderMode::Off),
            ),
            item("Submit invoice", fields("Invoice", ReminderMode::Off)),
        ],
        NOW,
    )
    .unwrap();
    let id = list(&db)
        .unwrap()
        .into_iter()
        .find(|todo| todo.title == "Contract")
        .unwrap()
        .id;
    edit(&db, &id, &fields("Updated", ReminderMode::Off), NOW).unwrap();
    set_completed(&db, &id, true, NOW).unwrap();
    assert_eq!(
        existing(&db, "mail", &["RETURN the contract", "other"]).unwrap(),
        vec![true, false]
    );
    let retry = [item(
        "return the contract",
        fields("Discard", ReminderMode::Off),
    )];
    save_batch(&db, "mail", &retry, NOW + 20).unwrap();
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
    save_batch(&db, "mail", &retry, NOW + 25).unwrap();
    drop(db);

    let db = Database::open(&file).unwrap();
    let items = list(&db).unwrap();
    assert_eq!(items.len(), 2);
    let restored = items.iter().find(|todo| todo.id == id).unwrap();
    assert_eq!(restored.title, "Updated");
    assert_eq!(restored.completed_at, Some(NOW));
    assert_eq!(restored.source_subject, "Original subject");
    assert_eq!(restored.action_excerpt, "Return the contract");
    assert!(source(&db, &id).unwrap().is_none());
    set_completed(&db, &id, false, NOW + 30).unwrap();
    delete(&db, &id).unwrap();
    assert_eq!(list(&db).unwrap().len(), 1);
}

#[test]
fn rolls_back_batch_when_a_later_insert_fails_and_retries_safely() {
    let db = database();
    db.with_connection(|db| {
        db.execute_batch(
            "CREATE TRIGGER fail_todo BEFORE INSERT ON email_todos
             WHEN NEW.title='Invoice' BEGIN SELECT RAISE(ABORT, 'simulated write failure'); END;",
        )?;
        Ok(())
    })
    .unwrap();
    let batch = [
        item("Return contract", fields("Contract", ReminderMode::Off)),
        item("Submit invoice", fields("Invoice", ReminderMode::Off)),
    ];
    assert!(save_batch(&db, "mail", &batch, NOW).is_err());
    assert!(list(&db).unwrap().is_empty());
    db.with_connection(|db| {
        db.execute_batch("DROP TRIGGER fail_todo")?;
        Ok(())
    })
    .unwrap();
    std::thread::scope(|scope| {
        let save = || save_batch(&db, "mail", &batch, NOW).unwrap();
        scope.spawn(save);
        scope.spawn(save);
    });
    assert_eq!(list(&db).unwrap().len(), 2);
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
    save_batch(
        &db,
        "mail",
        &[
            item("date today", custom(Some(today), None, NOW + 11)),
            item("no date", custom(None, None, NOW + 12)),
            item("past exact", custom(None, Some(NOW + 20), NOW + 13)),
            item("live followup", custom(Some(today), None, NOW + 60)),
        ],
        NOW,
    )
    .unwrap();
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

    save_batch(
        &db,
        "mail",
        &[item(
            "missed after midnight",
            custom(Some(today), None, NOW + 70),
        )],
        NOW,
    )
    .unwrap();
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
    let original = custom(None, None, NOW + 10);
    save_batch(&db, "mail", &[item("follow up", original)], NOW).unwrap();
    let id = list(&db).unwrap().remove(0).id;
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
