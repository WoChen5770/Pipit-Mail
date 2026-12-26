use super::{
    date_windows::{custom_window, recent_window, Window},
    digest_requests::{DigestFailure, DigestOptions},
    digests::inbox_condition,
    scheduler::Priority,
    store::SettingsStore,
    AutoDigestScope, AutoDigestSelection, EmailAi, EmailAiAction, EmailAiSettings, RequestMode,
};
use crate::i18n;
use crate::{database::Database, events::CoreEvent, sync::MailSync, CoreError, Result};
use chrono::{DateTime, Local, Utc};
use futures_util::{stream::FuturesUnordered, StreamExt};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::sync::Notify;

#[derive(Debug, Serialize)]
pub struct ScopePreview {
    pub pending: u64,
    pub without_body: u64,
}

fn scope_window(scope: &AutoDigestScope, now: DateTime<Local>) -> Result<Option<Window>> {
    scope.validate()?;
    match scope {
        AutoDigestScope::NewOnly => Ok(None),
        AutoDigestScope::RecentDays { days } => Ok(Some(recent_window(now, *days)?)),
        AutoDigestScope::DateRange {
            start_date,
            end_date,
        } => Ok(Some(custom_window(start_date, end_date)?)),
    }
}

#[derive(Default)]
pub(super) struct AutoDigestWorker {
    wake: Arc<Notify>,
}

#[derive(Clone)]
pub(crate) struct AutoDigestIntake {
    settings: Arc<SettingsStore>,
    wake: Arc<Notify>,
}

impl AutoDigestIntake {
    pub(crate) fn with_since<T>(&self, apply: impl FnOnce(Option<i64>) -> Result<T>) -> Result<T> {
        self.settings.with_auto_digest_since(apply)
    }

    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }
}

pub(crate) fn enqueue_auto_arrival(db: &Connection, message_id: &str, since: i64) -> Result<()> {
    db.execute(
        &format!(
            "INSERT INTO email_ai_digest_jobs(message_id,scope_since)
             SELECT m.id,?2 FROM messages m JOIN accounts a ON a.id=m.account_id
             WHERE m.id=?1 AND m.ai_arrived_at>=?2 AND {}
             AND NOT EXISTS (SELECT 1 FROM email_ai_digests d WHERE d.message_id=m.id)
             ON CONFLICT(message_id) DO UPDATE SET scope_since=excluded.scope_since,
                 status='pending',attempts=0,next_retry_at=0,last_error=NULL,updated_at=unixepoch()
             WHERE email_ai_digest_jobs.scope_since < excluded.scope_since
               AND email_ai_digest_jobs.status <> 'skipped'",
            inbox_condition()
        ),
        params![message_id, since],
    )?;
    Ok(())
}

fn reconcile_scope(db: &Database, since: i64, scope: &AutoDigestScope) -> Result<()> {
    db.with_connection(|db| {
        let previous = db
            .query_row(
                "SELECT scope_since FROM email_ai_digest_queue_state WHERE id=1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        if previous == Some(since) {
            return Ok(());
        }
        let anchor = DateTime::from_timestamp_millis(since)
            .ok_or_else(|| {
                CoreError::InvalidInput(
                    i18n::pick(
                        "自动摘要启用日期无效",
                        "Invalid date for enabling automatic summaries",
                    )
                    .into(),
                )
            })?
            .with_timezone(&Local);
        let window = scope_window(scope, anchor)?;
        let tx = db.transaction()?;
        tx.execute(
            "DELETE FROM email_ai_digest_jobs WHERE status<>'skipped' AND scope_since<>?1",
            [since],
        )?;
        if let Some((start, end)) = window {
            tx.execute(
                &format!(
                    "INSERT INTO email_ai_digest_jobs(message_id,scope_since)
                     SELECT m.id,?1 FROM messages m JOIN accounts a ON a.id=m.account_id
                     WHERE m.date>=?2 AND m.date<?3 AND {}
                     AND NOT EXISTS (SELECT 1 FROM email_ai_digests d WHERE d.message_id=m.id)
                     ON CONFLICT(message_id) DO NOTHING",
                    inbox_condition()
                ),
                params![since, start, end],
            )?;
        }
        tx.execute(
            "INSERT INTO email_ai_digest_queue_state(id,scope_since) VALUES (1,?1)
             ON CONFLICT(id) DO UPDATE SET scope_since=excluded.scope_since",
            [since],
        )?;
        tx.commit()?;
        Ok(())
    })
}

fn ready_jobs(db: &Database, since: i64, limit: usize) -> Result<Vec<(String, u8)>> {
    db.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "SELECT j.message_id,j.attempts FROM email_ai_digest_jobs j
             JOIN messages m ON m.id=j.message_id JOIN accounts a ON a.id=m.account_id
             WHERE j.scope_since=?1 AND j.status='pending' AND j.next_retry_at<=unixepoch()
               AND m.eml_path IS NOT NULL AND m.is_arrival=0 AND {}
             ORDER BY j.next_retry_at,m.date DESC,m.id LIMIT ?2",
            inbox_condition()
        ))?;
        let rows =
            statement.query_map(params![since, limit], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

fn next_retry_delay(db: &Database, since: i64) -> Result<Option<Duration>> {
    db.with_connection(|db| {
        let delay = db
            .prepare_cached(&format!(
                "SELECT MIN(j.next_retry_at) - unixepoch() FROM email_ai_digest_jobs j
                 JOIN messages m ON m.id=j.message_id JOIN accounts a ON a.id=m.account_id
                 WHERE j.scope_since=?1 AND j.status='pending' AND j.next_retry_at>unixepoch()
                   AND m.eml_path IS NOT NULL AND m.is_arrival=0 AND {}",
                inbox_condition()
            ))?
            .query_row([since], |row| row.get::<_, Option<i64>>(0))?;
        Ok(delay.map(|seconds| Duration::from_secs(seconds.clamp(1, 60) as u64)))
    })
}

enum JobOutcome {
    Pause,
    Retry,
    Skip,
    Fail,
}

fn failed_job(error: &DigestFailure) -> JobOutcome {
    match error {
        DigestFailure::Model(CoreError::Authentication(_) | CoreError::InvalidInput(_))
        | DigestFailure::Route(CoreError::Authentication(_) | CoreError::InvalidInput(_)) => {
            JobOutcome::Pause
        }
        DigestFailure::Model(CoreError::Network(_)) => JobOutcome::Retry,
        DigestFailure::Message(CoreError::InvalidInput(_)) => JobOutcome::Skip,
        _ => JobOutcome::Fail,
    }
}

fn record_failure(
    db: &Database,
    since: i64,
    id: &str,
    attempts: u8,
    outcome: JobOutcome,
    error: &CoreError,
) -> Result<()> {
    let (status, delay) = match outcome {
        JobOutcome::Retry if attempts < 3 => ("pending", 5 * 2_i64.pow(attempts.into())),
        JobOutcome::Skip => ("skipped", 0),
        _ => ("failed", 0),
    };
    db.with_connection(|db| {
        db.execute(
            "UPDATE email_ai_digest_jobs SET status=?3,attempts=attempts+1,
                 next_retry_at=unixepoch()+?4,last_error=?5,updated_at=unixepoch()
             WHERE message_id=?1 AND scope_since=?2 AND status='pending'",
            params![id, since, status, delay, error.to_string()],
        )?;
        Ok(())
    })
}

impl EmailAi {
    pub fn attach_auto_digests(&self, mail: &MailSync) {
        *mail
            .auto_digest_intake
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(AutoDigestIntake {
            settings: self.settings.clone(),
            wake: self.automatic.wake.clone(),
        });
    }

    pub fn preview_auto_digest_scope(
        &self,
        mail: &MailSync,
        scope: &AutoDigestScope,
    ) -> Result<ScopePreview> {
        let Some((start, end)) = scope_window(scope, Local::now())? else {
            return Ok(ScopePreview {
                pending: 0,
                without_body: 0,
            });
        };
        mail.database.with_connection(|db| {
            Ok(db.query_row(
                &format!(
                    "SELECT count(*),count(*) FILTER (WHERE m.eml_path IS NULL)
                     FROM messages m JOIN accounts a ON a.id=m.account_id
                     WHERE m.date>=?1 AND m.date<?2 AND {}
                       AND NOT EXISTS (SELECT 1 FROM email_ai_digests d WHERE d.message_id=m.id)",
                    inbox_condition()
                ),
                params![start, end],
                |row| {
                    Ok(ScopePreview {
                        pending: row.get(0)?,
                        without_body: row.get(1)?,
                    })
                },
            )?)
        })
    }

    pub fn select_auto_digest(
        &self,
        mail: &MailSync,
        selection: AutoDigestSelection,
    ) -> Result<EmailAiSettings> {
        let settings = self
            .settings
            .select_auto_digest(selection, Utc::now().timestamp_millis())?;
        if let Some(since) = settings.auto_digest_since {
            self.settings.with_version(
                EmailAiAction::Summarize,
                &settings.summarization_version,
                Some(since),
                || reconcile_scope(&mail.database, since, &settings.auto_digest_scope),
            )?;
        }
        Ok(settings)
    }

    pub fn resume_auto_digests(&self) -> Result<EmailAiSettings> {
        let settings = self.settings()?;
        if let Some(since) = settings
            .auto_digest_since
            .filter(|_| settings.auto_digest_enabled)
        {
            self.settings
                .prepare_action(EmailAiAction::Summarize, &settings.summarization_version)?;
            self.settings
                .set_auto_digest_error(since, &settings.summarization_version, None)?;
        }
        self.settings()
    }

    pub async fn run_auto_digests(self, mail: Arc<MailSync>) {
        let mut changes = self.settings.subscribe();
        loop {
            match self.settings() {
                Ok(settings) => {
                    if let Some(since) = settings.auto_digest_since.filter(|_| {
                        settings.auto_digest_enabled && settings.auto_digest_error.is_none()
                    }) {
                        self.process_auto_digests(&mail, &mut changes, &settings, since)
                            .await;
                    } else if changes.changed().await.is_err() {
                        break;
                    }
                }
                Err(error) => {
                    eprintln!("Could not load email AI settings for auto digests: {error}");
                    tokio::select! {
                        changed = changes.changed() => {
                            if changed.is_err() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    }
                }
            }
        }
    }

    async fn process_auto_digests(
        &self,
        mail: &Arc<MailSync>,
        changes: &mut tokio::sync::watch::Receiver<()>,
        settings: &EmailAiSettings,
        since: i64,
    ) {
        let version = &settings.summarization_version;
        if let Err(error) =
            self.settings
                .with_version(EmailAiAction::Summarize, version, Some(since), || {
                    reconcile_scope(&mail.database, since, &settings.auto_digest_scope)
                })
        {
            self.pause_auto_digests(mail, since, version, &error, changes)
                .await;
            return;
        }
        let mut running = FuturesUnordered::new();
        let mut active = HashSet::new();
        let mut limit = auto_limit(settings);
        loop {
            let wake = self.automatic.wake.notified();
            if active.len() < limit {
                let jobs = match ready_jobs(&mail.database, since, limit + active.len()) {
                    Ok(jobs) => jobs,
                    Err(error) => {
                        drop(running);
                        self.pause_auto_digests(mail, since, version, &error, changes)
                            .await;
                        return;
                    }
                };
                for (id, attempts) in jobs {
                    if active.len() == limit {
                        break;
                    }
                    if active.insert(id.clone()) {
                        let mut request = self.request_digest(
                            mail,
                            &id,
                            version,
                            DigestOptions {
                                priority: Priority::Background,
                                fetch_missing: false,
                                inbox_only: true,
                                regenerate: false,
                                background_since: Some(since),
                            },
                        );
                        running.push(async move { (id, attempts, request.result().await) });
                    }
                }
            }
            let wait = if active.len() < limit {
                next_retry_delay(&mail.database, since)
                    .ok()
                    .flatten()
                    .unwrap_or(Duration::from_secs(60))
            } else {
                Duration::from_secs(60)
            };
            tokio::select! {
                biased;
                _ = changes.changed() => {
                    let Ok(current) = self.settings() else { return };
                    if current.auto_digest_since != Some(since)
                        || current.summarization_version != *version
                        || current.auto_digest_error.is_some()
                    {
                        return;
                    }
                    limit = auto_limit(&current);
                }
                Some((id, attempts, result)) = running.next() => {
                    active.remove(&id);
                    if let Err(error) = result {
                        let outcome = failed_job(&error);
                        if matches!(outcome, JobOutcome::Pause) {
                            drop(running);
                            self.pause_auto_digests(mail, since, version, error.error(), changes).await;
                            return;
                        }
                        if let Err(error) = record_failure(&mail.database, since, &id, attempts, outcome, error.error()) {
                            drop(running);
                            self.pause_auto_digests(mail, since, version, &error, changes).await;
                            return;
                        }
                    }
                }
                _ = wake => {},
                _ = tokio::time::sleep(wait) => {},
            }
        }
    }

    async fn pause_auto_digests(
        &self,
        mail: &MailSync,
        since: i64,
        version: &str,
        error: &CoreError,
        changes: &mut tokio::sync::watch::Receiver<()>,
    ) {
        match self
            .settings
            .set_auto_digest_error(since, version, Some(error.to_string()))
        {
            Ok(true) => mail.emit(CoreEvent::EmailAiSettingsChanged),
            Ok(false) => {}
            Err(_) => {
                // A settings write failure must not trigger a tight model retry loop.
                let _ = changes.changed().await;
            }
        }
    }
}

fn auto_limit(settings: &EmailAiSettings) -> usize {
    match settings.request_mode {
        RequestMode::Concurrent => settings.max_concurrency,
        RequestMode::Queue => 1,
    }
}
