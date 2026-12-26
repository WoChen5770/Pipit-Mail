use crate::i18n;
mod envelope;
mod folder_management;
mod mutations;

pub(crate) use folder_management::ensure_drafts_mailbox;
pub use folder_management::FolderAction;
pub use mutations::Mutation;
pub(crate) use mutations::{enqueue as enqueue_mutation, expunge as expunge_uid};

use crate::{
    accounts::{Account, Accounts, AuthState},
    blobs::BlobStore,
    config::Preferences,
    database::Database,
    events::CoreEvent,
    mailbox::inbox_unread,
    protocol::{imap_command, imap_error, imap_request, ImapConnection},
    provider::AuthType,
    reader::ReaderCache,
    CoreError, Result,
};
use async_imap::{error::Error as ImapError, extensions::idle::IdleResponse};
use chrono::{DateTime, Utc};
use envelope::{locations, Location};
use futures_util::TryStreamExt;
use mail_parser::MessageParser;
use rusqlite::{params, OptionalExtension};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::{watch, Mutex, Notify, RwLock},
    task::JoinHandle,
    time::{sleep_until, Instant},
};

const IDLE_HEARTBEAT: Duration = Duration::from_secs(120);

fn needs_reauthorization(auth_type: AuthType, error: &CoreError) -> bool {
    matches!(error, CoreError::ReauthorizationRequired(_))
        || (auth_type == AuthType::Password && matches!(error, CoreError::Authentication(_)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct SyncIntervals {
    full: Duration,
    poll: Duration,
}

impl From<&Preferences> for SyncIntervals {
    fn from(preferences: &Preferences) -> Self {
        let full_minutes = preferences.full_sync_interval_minutes.clamp(1, 60);
        let poll_seconds = preferences.fallback_poll_interval_seconds.clamp(15, 300);
        Self {
            full: Duration::from_secs(u64::from(full_minutes) * 60),
            poll: Duration::from_secs(u64::from(poll_seconds)),
        }
    }
}

async fn wait_for_scheduled_sync(
    intervals: &mut watch::Receiver<SyncIntervals>,
    last_full: Instant,
    polling_since: Option<Instant>,
) {
    loop {
        let current = *intervals.borrow_and_update();
        let full_due = last_full + current.full;
        let due = polling_since.map_or(full_due, |start| full_due.min(start + current.poll));
        tokio::select! {
            _ = sleep_until(due) => return,
            update = intervals.changed() => {
                if update.is_err() {
                    sleep_until(due).await;
                    return;
                }
            }
        }
    }
}

struct Worker {
    wake: Arc<Notify>,
    cancel: Arc<Notify>,
    task: JoinHandle<()>,
}

pub struct MailSync {
    pub database: Arc<Database>,
    pub blobs: BlobStore,
    pub accounts: Arc<Accounts>,
    pub(crate) compose_assets_gate: std::sync::Mutex<()>,
    pub(crate) compose_wake: Notify,
    pub(crate) reader_cache: ReaderCache,
    pub(crate) auto_digest_intake: std::sync::Mutex<Option<crate::email_ai::AutoDigestIntake>>,
    emit: Box<dyn Fn(CoreEvent) + Send + Sync>,
    workers: Mutex<HashMap<String, Worker>>,
    contact_worker: Mutex<Option<JoinHandle<()>>>,
    recipient_worker: Mutex<Option<JoinHandle<()>>>,
    folder_locks: Mutex<HashMap<String, Arc<RwLock<()>>>>,
    intervals: watch::Sender<SyncIntervals>,
    foreground_fetches: AtomicUsize,
    foreground_started: Notify,
}

impl MailSync {
    pub fn new(
        database: Arc<Database>,
        blobs: BlobStore,
        accounts: Arc<Accounts>,
        emit: impl Fn(CoreEvent) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            database,
            blobs,
            accounts,
            compose_assets_gate: std::sync::Mutex::new(()),
            compose_wake: Notify::new(),
            reader_cache: ReaderCache::default(),
            auto_digest_intake: std::sync::Mutex::new(None),
            emit: Box::new(emit),
            workers: Mutex::new(HashMap::new()),
            contact_worker: Mutex::new(None),
            recipient_worker: Mutex::new(None),
            folder_locks: Mutex::new(HashMap::new()),
            intervals: watch::channel(SyncIntervals::from(&Preferences::default())).0,
            foreground_fetches: AtomicUsize::new(0),
            foreground_started: Notify::new(),
        })
    }

    pub fn set_sync_intervals(&self, preferences: &Preferences) {
        let next = SyncIntervals::from(preferences);
        self.intervals.send_if_modified(|current| {
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }

    pub async fn start(self: &Arc<Self>) -> Result<()> {
        let mut contacts = self.contact_worker.lock().await;
        if contacts.is_none() {
            *contacts = Some(tokio::spawn(crate::contacts::run_in_background(
                self.clone(),
            )));
        }
        drop(contacts);
        self.recipient_worker.lock().await.get_or_insert_with(|| {
            tokio::spawn(crate::recipient_evidence::run_in_background(self.clone()))
        });
        let mut workers = self.workers.lock().await;
        for account in self.accounts.list()? {
            if account.settings.enabled && !workers.contains_key(&account.id) {
                Self::launch(self, &mut workers, account);
            }
        }
        Ok(())
    }

    pub async fn restart(self: &Arc<Self>, id: &str) -> Result<()> {
        let previous = self.workers.lock().await.remove(id);
        if let Some(worker) = previous {
            Self::stop(worker).await;
        }
        crate::compose::recover_outbox_for(&self.database, Some(id))?;
        let account = self.accounts.get(id)?;
        if account.settings.enabled {
            loop {
                let mut workers = self.workers.lock().await;
                if let Some(existing) = workers.remove(id) {
                    drop(workers);
                    Self::stop(existing).await;
                } else {
                    Self::launch(self, &mut workers, account);
                    break;
                }
            }
        } else {
            self.status(id, "paused", None);
        }
        Ok(())
    }

    pub async fn delete_account(self: &Arc<Self>, id: &str) -> Result<()> {
        let previous = self.workers.lock().await.remove(id);
        if let Some(worker) = previous {
            Self::stop(worker).await;
        }
        let folders = self.folder_lock(id).await;
        let _folders = folders.write().await;
        if let Err(error) = self.accounts.delete(id).await {
            if let Ok(account) = self.accounts.get(id) {
                if account.settings.enabled {
                    let mut workers = self.workers.lock().await;
                    if !workers.contains_key(id) {
                        Self::launch(self, &mut workers, account);
                    }
                }
            }
            return Err(error);
        }
        self.folder_locks.lock().await.remove(id);
        self.changed(id);
        Ok(())
    }

    pub async fn shutdown(&self) {
        if let Some(worker) = self.contact_worker.lock().await.take() {
            worker.abort();
            let _ = worker.await;
        }
        if let Some(worker) = self.recipient_worker.lock().await.take() {
            worker.abort();
            let _ = worker.await;
        }
        let mut workers = self.workers.lock().await;
        let stops = workers.drain().map(|(_, worker)| Self::stop(worker));
        futures_util::future::join_all(stops).await;
    }

    async fn stop(mut worker: Worker) {
        worker.cancel.notify_one();
        if tokio::time::timeout(Duration::from_secs(3), &mut worker.task)
            .await
            .is_err()
        {
            worker.task.abort();
            let _ = worker.task.await;
        }
    }

    pub async fn wake(&self, account_id: Option<&str>) {
        for (id, worker) in self.workers.lock().await.iter() {
            if account_id.is_none_or(|account_id| id == account_id) {
                worker.wake.notify_one();
            }
        }
    }

    pub(crate) async fn folder_lock(&self, account_id: &str) -> Arc<RwLock<()>> {
        self.folder_locks
            .lock()
            .await
            .entry(account_id.to_owned())
            .or_default()
            .clone()
    }

    fn launch(self: &Arc<Self>, workers: &mut HashMap<String, Worker>, account: Account) {
        let id = account.id.clone();
        let sync = self.clone();
        let wake = Arc::new(Notify::new());
        let cancel = Arc::new(Notify::new());
        let signals = (wake.clone(), cancel.clone());
        let task = tokio::spawn(async move {
            tokio::select! {
                _ = signals.1.notified() => {},
                _ = async {
                    tokio::join!(
                        sync.run_account(&account, &signals.0),
                        sync.background_bodies(&account),
                        crate::compose::deliver_in_background(&sync, &account),
                        crate::compose::sync_drafts_in_background(&sync, &account),
                    );
                } => {},
            }
        });
        workers.insert(id, Worker { task, wake, cancel });
    }

    pub fn emit(&self, event: CoreEvent) {
        (self.emit)(event);
    }

    pub fn wake_contacts(&self) {
        self.compose_wake.notify_waiters();
    }

    pub fn changed(&self, account_id: &str) {
        self.compose_wake.notify_waiters();
        self.wake_auto_digests();
        self.emit(CoreEvent::MailChanged {
            account_id: account_id.into(),
        });
        if let Ok(count) = self.database.with_connection(|db| inbox_unread(db)) {
            self.emit(CoreEvent::UnreadChanged { count });
        }
    }

    pub(crate) fn wake_auto_digests(&self) {
        let guard = self
            .auto_digest_intake
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(intake) = guard.as_ref() {
            intake.wake();
        }
    }

    fn status(&self, id: &str, phase: &str, message: Option<String>) {
        let language = i18n::current_language();
        let message = message.or_else(|| {
            let (zh_cn, en) = match phase {
                "syncing" => ("正在同步", "Syncing"),
                "online" => ("已连接", "Connected"),
                "paused" => ("已暂停", "Paused"),
                _ => return None,
            };
            Some(i18n::pick_for(language, zh_cn, en).into())
        });
        self.emit(CoreEvent::SyncStatus {
            account_id: id.into(),
            phase: phase.into(),
            message,
            language,
        });
    }

    async fn run_account(&self, account: &Account, wake: &Notify) {
        let mut delay = 2;
        loop {
            self.status(&account.id, "syncing", None);
            match self.cycle(account, wake, &mut delay).await {
                Ok(()) => {}
                Err(error) if needs_reauthorization(account.settings.auth_type, &error) => {
                    if account.settings.auth_type == AuthType::Password {
                        let _ = self
                            .accounts
                            .set_auth_state(&account.id, AuthState::ReauthRequired);
                    }
                    self.status(&account.id, "reauth_required", Some(error.to_string()));
                    self.emit(CoreEvent::AccountsChanged);
                    wake.notified().await;
                }
                Err(error) => {
                    self.status(&account.id, "offline", Some(error.to_string()));
                    tokio::select! { _ = wake.notified() => {}, _ = tokio::time::sleep(Duration::from_secs(delay)) => {} }
                    delay = (delay * 2).min(120);
                }
            }
        }
    }

    async fn cycle(&self, account: &Account, wake: &Notify, retry_delay: &mut u64) -> Result<()> {
        let mut connection = self.accounts.imap(account).await?;
        let mut last_full = Instant::now();
        let mut intervals = self.intervals.subscribe();
        let mut full = true;
        let mut idle_supported = connection.capabilities.has_str("IDLE");
        let folder_lock = self.folder_lock(&account.id).await;
        'sync: loop {
            let folder_guard = folder_lock.read().await;
            let folders = if full {
                let list =
                    folder_management::refresh(&self.database, account, &mut connection).await?;
                self.changed(&account.id);
                list
            } else {
                self.database.with_connection(|db| {
                    folder_management::stored_folders(db, &account.id, true)
                })?
            };
            let mut draft_mailboxes = Vec::new();
            for folder in &folders {
                if let Some(mailbox) = envelope::synchronize_folder(
                    self,
                    account,
                    &mut connection,
                    folder,
                    |contacts_changed| {
                        self.changed(&account.id);
                        if contacts_changed {
                            self.emit(CoreEvent::ContactsChanged);
                        }
                    },
                )
                .await?
                {
                    draft_mailboxes.push(mailbox);
                }
            }
            envelope::reconcile_drafts(self, &account.id, &draft_mailboxes).await?;
            self.database.with_connection(|db| {
                db.execute(
                    "DELETE FROM messages WHERE account_id=?1 AND move_to IS NULL
                    AND NOT EXISTS (SELECT 1 FROM message_folders WHERE message_id=messages.id)
                    AND NOT EXISTS (SELECT 1 FROM pending_ops WHERE message_id=messages.id)
                    AND NOT EXISTS (SELECT 1 FROM drafts d WHERE d.account_id=messages.account_id
                        AND (d.remote_cache_id=messages.id OR d.conflict_message_id=messages.id))",
                    [&account.id],
                )?;
                Ok(())
            })?;
            if full {
                let _ = self.blobs.gc();
            }
            self.process_arrivals(&account.id)?;
            drop(folder_guard);
            loop {
                let drained = {
                    let _guard = folder_lock.read().await;
                    mutations::drain(self, &account.id, &mut connection, full).await?
                };
                if drained.changed {
                    self.changed(&account.id);
                }
                if drained.needs_full_sync {
                    full = true;
                    self.status(&account.id, "syncing", None);
                    continue 'sync;
                }
                if !drained.changed {
                    break;
                }
            }
            if full {
                last_full = Instant::now();
            }
            *retry_delay = 2;
            self.status(&account.id, "online", None);
            let inbox = folders.iter().find(|folder| folder.inbox);
            let mut manual = false;
            if let Some(inbox) = inbox.filter(|_| idle_supported) {
                imap_request(connection.session.select(&inbox.name)).await?;
                let mut idle = connection.session.idle();
                match imap_command(idle.init()).await {
                    Ok(()) => {
                        let result = {
                            let (wait, _interrupt) = idle.wait_with_timeout(IDLE_HEARTBEAT);
                            tokio::select! {
                                _ = wake.notified() => { manual = true; None }
                                _ = wait_for_scheduled_sync(&mut intervals, last_full, None) => None,
                                result = wait => Some(result.map_err(imap_error)?),
                            }
                        };
                        connection.session = imap_request(idle.done()).await?;
                        if matches!(result, Some(IdleResponse::Timeout)) {
                            imap_request(connection.session.noop()).await?;
                        }
                    }
                    Err(ImapError::No(_) | ImapError::Bad(_)) => {
                        idle_supported = false;
                        connection = self.accounts.imap(account).await?;
                    }
                    Err(error) => return Err(imap_error(error)),
                }
            } else {
                let polling_since = Instant::now();
                tokio::select! {
                    _ = wake.notified() => { manual = true; }
                    _ = wait_for_scheduled_sync(&mut intervals, last_full, Some(polling_since)) => {}
                }
            }
            full = manual || last_full.elapsed() >= intervals.borrow().full;
            if full {
                self.status(&account.id, "syncing", None);
            }
        }
    }

    pub async fn raw_message(&self, id: &str) -> Result<Vec<u8>> {
        let source = self.source(id)?;
        self.read_raw_source(id, &source).await.map(|(raw, _)| raw)
    }

    pub(crate) async fn read_raw_source(
        &self,
        id: &str,
        source: &Source,
    ) -> Result<(Vec<u8>, String)> {
        if let Some(path) = &source.path {
            return Ok((self.blobs.read_eml(path)?, path.clone()));
        }
        self.foreground_fetches.fetch_add(1, Ordering::AcqRel);
        let _foreground = Foreground(&self.foreground_fetches);
        self.foreground_started.notify_waiters();
        let account = self.accounts.get(&source.account_id)?;
        let mut connection = self.accounts.imap(&account).await?;
        let fetched = self.fetch_raw(&mut connection, id, source).await?;
        let _ = tokio::time::timeout(Duration::from_secs(2), connection.session.logout()).await;
        let _ = self.process_arrivals(&source.account_id);
        self.changed(&source.account_id);
        Ok(fetched)
    }

    pub(crate) fn source(&self, id: &str) -> Result<Source> {
        self.database.with_connection(|db| {
            db.query_row(
                "SELECT account_id,date,eml_path FROM messages WHERE id=?1",
                [id],
                |row| {
                    Ok(Source {
                        account_id: row.get(0)?,
                        date: row.get(1)?,
                        path: row.get(2)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| {
                CoreError::NotFound(i18n::pick("邮件已不存在", "Message no longer exists").into())
            })
        })
    }

    pub(crate) fn message_locations(&self, id: &str) -> Result<Vec<Location>> {
        self.database.with_connection(|db| locations(db, id))
    }

    async fn fetch_raw(
        &self,
        connection: &mut ImapConnection,
        id: &str,
        source: &Source,
    ) -> Result<(Vec<u8>, String)> {
        let candidates = self.message_locations(id)?;
        for location in &candidates {
            let remote = imap_request(connection.session.examine(&location.name)).await?;
            if remote.uid_validity != Some(location.uidvalidity) {
                continue;
            }
            let raw = imap_request(async {
                let items = connection
                    .session
                    .uid_fetch(location.uid.to_string(), "(UID BODY.PEEK[])")
                    .await?
                    .try_collect::<Vec<_>>()
                    .await?;
                Ok(items
                    .iter()
                    .find(|item| item.uid == Some(location.uid))
                    .and_then(|item| item.body())
                    .map(|body| body.to_vec()))
            })
            .await?;
            if let Some(raw) = raw {
                let path = self.cache_body(id, source, &raw).await?;
                return Ok((raw, path));
            }
        }
        Err(CoreError::NotFound(
            i18n::pick(
                "服务器上的邮件已移动或不存在，请刷新后再试",
                "The message moved on the server or no longer exists. Refresh and try again.",
            )
            .into(),
        ))
    }

    async fn cache_body(&self, id: &str, source: &Source, raw: &[u8]) -> Result<String> {
        let month = DateTime::from_timestamp(source.date, 0)
            .map(|date| date.format("%Y-%m").to_string())
            .unwrap_or_else(|| Utc::now().format("%Y-%m").to_string());
        let blob = self.blobs.store_eml(&source.account_id, id, &month, raw)?;
        let message = MessageParser::default().parse(raw);
        let text = message
            .as_ref()
            .map(crate::reader::extract_body_text)
            .unwrap_or_default();
        let preview = crate::reader::build_preview(&text, 220);
        let (contacts_changed, account) = self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let updated = transaction.execute(
                "UPDATE messages SET eml_path=?2,body_text=?3,preview=?4 WHERE id=?1 AND eml_path IS NULL",
                params![id, blob.id, text, preview])?;
            let (contacts_changed, account) = if let (1, Some(message)) = (updated, message.as_ref()) {
                envelope::index_cached_attachments(&transaction, id, message)?;
                let mut evidence = crate::recipient_evidence::Evidence::default();
                evidence.headers(raw);
                let changed = evidence.store(&transaction, id)?;
                let account = crate::contacts::correspondence::record_with_contact_star(&transaction, id)?;
                (changed, account)
            } else {
                (false, None)
            };
            transaction.commit()?;
            Ok((contacts_changed, account))
        })?;
        if contacts_changed {
            self.emit(CoreEvent::ContactsChanged);
        }
        if let Some(account) = account {
            self.changed(&account);
            self.wake(Some(&account)).await;
        }
        Ok(blob.id)
    }

    async fn background_bodies(&self, account: &Account) {
        let mut idle_backoff = 2u64;
        loop {
            tokio::time::sleep(Duration::from_secs(idle_backoff)).await;
            if self.foreground_fetches.load(Ordering::Acquire) != 0 {
                continue;
            }
            let ids = self.database.with_connection(|db| {
                let mut statement = db.prepare_cached("SELECT id FROM messages m WHERE account_id=?1 AND eml_path IS NULL
                    AND is_deleted=0 AND EXISTS (SELECT 1 FROM message_folders WHERE message_id=m.id)
                    ORDER BY is_arrival DESC,date DESC LIMIT 20")?;
                let rows = statement.query_map([&account.id], |row| row.get::<_, String>(0))?;
                Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
            }).unwrap_or_default();
            if ids.is_empty() {
                idle_backoff = (idle_backoff * 2).min(30);
                continue;
            }
            let made_progress = tokio::select! {
                biased;
                _ = self.foreground_started.notified() => true,
                changed = self.backfill(account, &ids) => changed,
            };
            if made_progress {
                idle_backoff = 2;
            } else {
                idle_backoff = (idle_backoff.max(5) * 2).min(300);
            }
        }
    }

    async fn backfill(&self, account: &Account, ids: &[String]) -> bool {
        let mut connection = match self.accounts.imap(account).await {
            Ok(connection) => connection,
            Err(_) => {
                tokio::time::sleep(Duration::from_secs(30)).await;
                return false;
            }
        };
        let mut changed = false;
        for id in ids {
            if self.foreground_fetches.load(Ordering::Acquire) != 0 {
                break;
            }
            let Ok(source) = self.source(id) else {
                continue;
            };
            if source.path.is_some() {
                continue;
            }
            match self.fetch_raw(&mut connection, id, &source).await {
                Ok(_) => changed = true,
                Err(CoreError::NotFound(_)) => {}
                Err(_) => break,
            }
        }
        if changed {
            let _ = self.process_arrivals(&account.id);
            self.changed(&account.id);
        }
        let _ = imap_request(connection.session.logout()).await;
        changed
    }
}

pub(crate) struct Source {
    account_id: String,
    date: i64,
    pub(crate) path: Option<String>,
}

struct Foreground<'a>(&'a AtomicUsize);

impl Drop for Foreground<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_imap_rejection_allows_background_retry() {
        let imap_rejection = CoreError::Authentication("IMAP login refused".into());
        assert!(!needs_reauthorization(AuthType::Oauth2, &imap_rejection));
        assert!(needs_reauthorization(AuthType::Password, &imap_rejection));
        let revoked = CoreError::ReauthorizationRequired("Refresh grant revoked".into());
        assert!(needs_reauthorization(AuthType::Oauth2, &revoked));
        let unavailable = CoreError::Network("Token service unavailable".into());
        assert!(!needs_reauthorization(AuthType::Oauth2, &unavailable));
    }

    #[tokio::test(start_paused = true)]
    async fn waits_for_the_next_due_check_in_idle_and_polling() {
        let (_, mut intervals) = watch::channel(SyncIntervals::from(&Preferences::default()));
        for (poll, full_age_seconds, expected_seconds) in
            [(false, 0, 300), (true, 0, 45), (true, 290, 10)]
        {
            let now = Instant::now();
            wait_for_scheduled_sync(
                &mut intervals,
                now - Duration::from_secs(full_age_seconds),
                poll.then_some(now),
            )
            .await;
            assert_eq!(now.elapsed(), Duration::from_secs(expected_seconds));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn applies_interval_changes_to_running_waits() {
        for polling in [false, true] {
            let (sender, mut intervals) =
                watch::channel(SyncIntervals::from(&Preferences::default()));
            let now = Instant::now();
            let elapsed = async {
                wait_for_scheduled_sync(&mut intervals, now, polling.then_some(now)).await;
                now.elapsed()
            };
            let update = async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                sender.send_replace(SyncIntervals {
                    full: Duration::from_secs(600),
                    poll: Duration::from_secs(120),
                });
                tokio::time::sleep(Duration::from_secs(if polling { 50 } else { 300 })).await;
                sender.send_replace(SyncIntervals {
                    full: Duration::from_secs(360),
                    poll: Duration::from_secs(70),
                });
            };
            let (elapsed, ()) = tokio::join!(elapsed, update);
            assert_eq!(elapsed, Duration::from_secs(if polling { 70 } else { 360 }));
        }
    }
}
