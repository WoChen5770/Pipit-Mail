use crate::i18n;
use crate::{CoreError, Result};
use std::sync::{Mutex, MutexGuard};
use tokio::sync::oneshot;
use uuid::Uuid;

#[derive(Default)]
pub(super) struct Authorizations(Mutex<Option<Pending>>);

struct Pending {
    id: Uuid,
    sender: oneshot::Sender<()>,
    receiver: Option<oneshot::Receiver<()>>,
    committing: bool,
}

pub(super) struct Attempt<'a> {
    authorizations: &'a Authorizations,
    id: Uuid,
    pub cancelled: oneshot::Receiver<()>,
}

impl Authorizations {
    pub fn begin(&self) -> Result<Uuid> {
        let mut pending = self.pending()?;
        if pending
            .as_ref()
            .is_some_and(|entry| entry.receiver.is_none())
        {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "已有浏览器授权正在进行",
                    "Browser authorization is already in progress",
                )
                .into(),
            ));
        }
        let id = Uuid::new_v4();
        let (sender, receiver) = oneshot::channel();
        // Replace an unused reservation so a closed webview cannot block future attempts.
        *pending = Some(Pending {
            id,
            sender,
            receiver: Some(receiver),
            committing: false,
        });
        Ok(id)
    }

    pub fn claim(&self, id: Uuid) -> Result<Attempt<'_>> {
        let mut pending = self.pending()?;
        let cancelled = pending
            .as_mut()
            .filter(|entry| entry.id == id)
            .and_then(|entry| entry.receiver.take())
            .ok_or_else(cancelled_error)?;
        Ok(Attempt {
            authorizations: self,
            id,
            cancelled,
        })
    }

    pub fn cancel(&self, id: Uuid) -> Result<bool> {
        let mut pending = self.pending()?;
        if pending
            .as_ref()
            .is_some_and(|entry| entry.id == id && !entry.committing)
        {
            if let Some(entry) = pending.take() {
                let _ = entry.sender.send(());
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn commit(&self, id: Uuid) -> Result<()> {
        let mut pending = self.pending()?;
        let entry = pending
            .as_mut()
            .filter(|entry| entry.id == id && entry.receiver.is_none() && !entry.committing)
            .ok_or_else(cancelled_error)?;
        entry.committing = true;
        Ok(())
    }

    fn pending(&self) -> Result<MutexGuard<'_, Option<Pending>>> {
        self.0.lock().map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "无法访问浏览器授权状态",
                    "Authorization state is temporarily unavailable",
                )
                .into(),
            )
        })
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.authorizations.pending() {
            if pending.as_ref().is_some_and(|entry| entry.id == self.id) {
                *pending = None;
            }
        }
    }
}

pub(super) fn cancelled_error() -> CoreError {
    CoreError::Authentication(
        i18n::pick(
            "浏览器授权已取消，请重试",
            "Browser authorization was cancelled. Try again.",
        )
        .into(),
    )
}
