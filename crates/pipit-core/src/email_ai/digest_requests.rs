use super::{
    digests, message, privacy,
    scheduler::{AiScheduler, Priority, Ticket},
    store::PreparedRoute,
    summary, EmailAi, EmailAiAction, EmailAiOutput, EmailAiResult,
};
use crate::i18n;
use crate::{events::CoreEvent, sync::MailSync, CoreError};
use futures_util::future::{BoxFuture, FutureExt, Shared, WeakShared};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::sync::Mutex as AsyncMutex;

#[derive(Clone, Copy)]
pub(super) struct DigestOptions {
    pub priority: Priority,
    pub fetch_missing: bool,
    pub inbox_only: bool,
    pub regenerate: bool,
    pub background_since: Option<i64>,
}

struct Dispatch {
    waiters: HashMap<u64, DigestOptions>,
    last_options: DigestOptions,
    last_waiter: u64,
    ticket: Option<u64>,
    started: bool,
}

impl Dispatch {
    fn options(&self) -> DigestOptions {
        self.waiters
            .values()
            .copied()
            .reduce(|mut merged, next| {
                if next.priority < merged.priority {
                    merged.priority = next.priority;
                    merged.background_since = next.background_since;
                }
                merged.fetch_missing |= next.fetch_missing;
                merged.inbox_only &= next.inbox_only;
                merged.regenerate |= next.regenerate;
                merged
            })
            .unwrap_or(self.last_options)
    }

    fn update_priority(&self, scheduler: &AiScheduler) {
        if let (Some(id), Some(priority)) = (
            self.ticket,
            self.waiters.values().map(|option| option.priority).min(),
        ) {
            scheduler.reprioritize(id, priority);
        }
    }

    fn enqueue(&mut self, scheduler: &AiScheduler) -> Ticket {
        let ticket = scheduler.enqueue(self.options().priority);
        self.ticket = Some(ticket.id);
        ticket
    }
}

#[derive(Debug)]
pub(super) enum DigestFailure {
    Message(CoreError),
    Model(CoreError),
    Route(CoreError),
}

impl DigestFailure {
    pub(super) fn error(&self) -> &CoreError {
        match self {
            Self::Message(error) | Self::Model(error) | Self::Route(error) => error,
        }
    }

    pub(super) fn to_core(&self) -> CoreError {
        match self.error() {
            CoreError::InvalidInput(s) => CoreError::InvalidInput(s.clone()),
            CoreError::NotFound(s) => CoreError::NotFound(s.clone()),
            CoreError::Io(e) => CoreError::Io(std::io::Error::new(e.kind(), e.to_string())),
            CoreError::Storage(s) => CoreError::Storage(s.clone()),
            CoreError::Authentication(s) => CoreError::Authentication(s.clone()),
            CoreError::ReauthorizationRequired(s) => CoreError::ReauthorizationRequired(s.clone()),
            CoreError::Network(s) => CoreError::Network(s.clone()),
            CoreError::Internal(s) => CoreError::Internal(s.clone()),
        }
    }
}

pub(super) type DigestResult = Result<EmailAiResult, Arc<DigestFailure>>;
type DigestFuture = BoxFuture<'static, DigestResult>;

pub(super) struct DigestRequest {
    dispatch: Arc<Mutex<Dispatch>>,
    future: Shared<DigestFuture>,
    scheduler: AiScheduler,
    waiter: u64,
}

impl DigestRequest {
    fn new(
        dispatch: Arc<Mutex<Dispatch>>,
        future: Shared<DigestFuture>,
        scheduler: &AiScheduler,
        options: DigestOptions,
    ) -> Self {
        let waiter = {
            let mut state = dispatch
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.last_waiter += 1;
            let waiter = state.last_waiter;
            state.waiters.insert(waiter, options);
            state.last_options = state.options();
            state.update_priority(scheduler);
            waiter
        };
        Self {
            dispatch,
            future,
            scheduler: scheduler.clone(),
            waiter,
        }
    }

    pub(super) fn started(&self) -> bool {
        self.dispatch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .started
    }

    pub(super) async fn result(&mut self) -> DigestResult {
        (&mut self.future).await
    }
}

impl Drop for DigestRequest {
    fn drop(&mut self) {
        let mut state = self
            .dispatch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.waiters.remove(&self.waiter);
        state.update_priority(&self.scheduler);
    }
}

struct PendingDigest {
    dispatch: Arc<Mutex<Dispatch>>,
    version: String,
    future: WeakShared<DigestFuture>,
    // An older route may still be settling when the user switches models.
    serial: Arc<AsyncMutex<()>>,
}

#[derive(Default)]
pub(super) struct DigestRequests(Mutex<HashMap<String, PendingDigest>>);

impl EmailAi {
    pub(super) fn request_digest(
        &self,
        mail: &Arc<MailSync>,
        message_id: &str,
        version: &str,
        options: DigestOptions,
    ) -> DigestRequest {
        let mut pending = self
            .digests
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.retain(|_, entry| Arc::strong_count(&entry.serial) > 1);
        if let Some(entry) = pending
            .get(message_id)
            .filter(|entry| entry.version == version)
        {
            if let Some(future) = entry.future.upgrade() {
                return DigestRequest::new(
                    entry.dispatch.clone(),
                    future,
                    &self.scheduler,
                    options,
                );
            }
        }
        let serial = pending
            .get(message_id)
            .map_or_else(Arc::default, |entry| entry.serial.clone());
        let dispatch = Arc::new(Mutex::new(Dispatch {
            waiters: HashMap::new(),
            last_options: options,
            last_waiter: 0,
            ticket: None,
            started: false,
        }));
        let future = {
            let ai = self.clone();
            let mail = mail.clone();
            let dispatch = dispatch.clone();
            let serial = serial.clone();
            let message_id = message_id.to_owned();
            let version = version.to_owned();
            async move {
                let _ongoing = serial.lock().await;
                let mut changes = ai.settings.subscribe();
                let invalidated = async {
                    loop {
                        if let Err(error) = ai.settings.check_version(EmailAiAction::Summarize, &version) {
                            break DigestFailure::Route(error);
                        }
                        let _ = changes.changed().await;
                    }
                };
                tokio::select! {
                    biased;
                    error = invalidated => Err(Arc::new(error)),
                    result = ai.run_digest(&mail, &message_id, &version, &dispatch) => result.map_err(Arc::new),
                }
            }.boxed().shared()
        };
        pending.insert(
            message_id.to_owned(),
            PendingDigest {
                dispatch: dispatch.clone(),
                version: version.to_owned(),
                future: future.downgrade().expect("new digest future"),
                serial,
            },
        );
        DigestRequest::new(dispatch, future, &self.scheduler, options)
    }

    async fn run_digest(
        &self,
        mail: &MailSync,
        message_id: &str,
        version: &str,
        dispatch: &Mutex<Dispatch>,
    ) -> Result<EmailAiResult, DigestFailure> {
        let action = EmailAiAction::Summarize;
        let options = dispatch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .options();
        self.settings
            .with_version(action, version, options.background_since, || Ok(()))
            .map_err(DigestFailure::Route)?;
        if options.inbox_only {
            digests::require_inbox(
                &mail.database,
                message_id,
                options.priority == Priority::Background,
            )
            .map_err(DigestFailure::Message)?;
        }
        if !options.regenerate {
            if let Some(stored) =
                digests::get(&mail.database, message_id).map_err(DigestFailure::Message)?
            {
                let model = self
                    .settings
                    .prepare_action(action, version)
                    .map_err(DigestFailure::Route)?;
                return Ok(digest_result(message_id, version, model, stored.summary));
            }
        }
        let raw = if options.fetch_missing {
            mail.raw_message(message_id).await
        } else {
            mail.cached_path(message_id).and_then(|path| {
                mail.blobs.read_eml(&path).map_err(|_| {
                    CoreError::NotFound(
                        i18n::pick(
                            "无法读取本地邮件原文，请重新打开邮件后重试",
                            "Could not read the local message. Reopen it and try again.",
                        )
                        .into(),
                    )
                })
            })
        }
        .map_err(DigestFailure::Message)?;
        let (mut email, sent) = message::extract_email(&raw).map_err(DigestFailure::Message)?;
        let mut privacy = privacy::Context::persistent(
            self.settings
                .privacy_settings()
                .map_err(DigestFailure::Route)?,
            &mail.database,
        )
        .map_err(DigestFailure::Message)?;
        let mut fields = privacy
            .protect_fragments(&[&email.subject, &email.body])
            .map_err(DigestFailure::Message)?
            .into_iter();
        email.subject = fields.next().unwrap_or_default();
        email.body = fields.next().unwrap_or_default();
        let excerpt = summary::excerpt_for_model(&email).map_err(DigestFailure::Message)?;
        let slot = dispatch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .enqueue(&self.scheduler);
        slot.wait().await;
        let options = dispatch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .options();
        if options.inbox_only {
            digests::require_inbox(
                &mail.database,
                message_id,
                options.priority == Priority::Background,
            )
            .map_err(DigestFailure::Message)?;
        }
        self.settings
            .with_version(action, version, options.background_since, || Ok(()))
            .map_err(DigestFailure::Route)?;
        let model = self
            .settings
            .prepare_action(action, version)
            .map_err(DigestFailure::Route)?;
        dispatch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .started = true;
        let completion = self
            .client
            .complete(
                &model,
                &summary::summary_instruction(model.language),
                excerpt.as_ref().unwrap_or(&email),
                &mut privacy,
            )
            .await
            .map_err(DigestFailure::Model)?;
        drop(slot);
        privacy
            .validate_response(summary::model_json(&completion))
            .map_err(DigestFailure::Message)?;
        let digest =
            summary::parse_summary(completion, &email, sent).map_err(DigestFailure::Message)?;
        let background_since = dispatch
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .options()
            .background_since;
        self.settings
            .with_version(action, version, background_since, || {
                digests::save_protected(
                    &mail.database,
                    message_id,
                    &digest,
                    model.language,
                    &privacy.tokens,
                )
            })
            .map_err(DigestFailure::Route)?;
        mail.emit(CoreEvent::EmailAiDigestChanged {
            message_id: message_id.into(),
        });
        Ok(digest_result(
            message_id,
            version,
            model,
            digests::restore_summary(digest, &privacy.tokens),
        ))
    }
}

fn digest_result(
    message_id: &str,
    version: &str,
    model: PreparedRoute,
    summary: super::EmailSummary,
) -> EmailAiResult {
    EmailAiResult {
        message_id: message_id.into(),
        action: EmailAiAction::Summarize,
        configuration_version: version.into(),
        provider_id: model.provider_id,
        provider_name: model.provider_name,
        model: model.model,
        endpoint_host: model.endpoint.authority().into(),
        output: EmailAiOutput::Summary(summary),
    }
}
