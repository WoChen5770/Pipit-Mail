use super::{OsSecretStore, Secret, SecretKind};
use crate::i18n;
use crate::{CoreError, Result};
use keyring::Entry;
use uuid::Uuid;
use zeroize::Zeroizing;

const CHUNK_SIZE: usize = 2048;
const MAX_CHUNKS: usize = 32;

struct Record {
    generation: Uuid,
    count: usize,
}

impl Record {
    fn load(entry: &Entry) -> Result<Option<Self>> {
        let value = match entry.get_password() {
            Ok(value) => value,
            Err(keyring::Error::NoEntry) => return Ok(None),
            Err(_) => return Err(error()),
        };
        let (generation, count) = value.split_once(':').ok_or_else(error)?;
        let generation = Uuid::parse_str(generation).map_err(|_| error())?;
        let count = count
            .parse::<usize>()
            .ok()
            .filter(|count| (1..=MAX_CHUNKS).contains(count))
            .ok_or_else(error)?;
        Ok(Some(Self { generation, count }))
    }

    fn chunk(&self, account_id: &str, index: usize) -> Result<Entry> {
        Entry::new(
            "io.pipit.mail",
            &format!("{account_id}:mail_credential:{}:{index}", self.generation),
        )
        .map_err(|_| error())
    }

    fn remove_chunks(&self, account_id: &str) -> Result<()> {
        for index in 0..self.count {
            remove(&self.chunk(account_id, index)?)?;
        }
        Ok(())
    }
}

pub(super) fn write(account_id: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        return Err(CoreError::InvalidInput(
            i18n::pick("账户凭据不能为空", "The account credential cannot be empty").into(),
        ));
    }
    let entry = OsSecretStore::entry(account_id, SecretKind::MailCredential)?;
    let previous = Record::load(&entry).ok().flatten();
    let record = Record {
        generation: Uuid::new_v4(),
        count: value.len().div_ceil(CHUNK_SIZE),
    };
    if !(1..=MAX_CHUNKS).contains(&record.count) {
        return Err(CoreError::Authentication(
            i18n::pick(
                "账户凭据超出系统凭据库允许的大小",
                "The account credential exceeds the system credential store’s size limit",
            )
            .into(),
        ));
    }
    let result = (|| {
        for (index, chunk) in value.as_bytes().chunks(CHUNK_SIZE).enumerate() {
            record
                .chunk(account_id, index)?
                .set_secret(chunk)
                .map_err(|_| error())?;
        }
        entry
            .set_password(&format!("{}:{}", record.generation, record.count))
            .map_err(|_| error())
    })();
    if result.is_err() {
        let _ = record.remove_chunks(account_id);
    } else if let Some(previous) = previous {
        let _ = previous.remove_chunks(account_id);
    }
    result
}

pub(super) fn read(account_id: &str) -> Result<Option<Secret>> {
    let entry = OsSecretStore::entry(account_id, SecretKind::MailCredential)?;
    let Some(record) = Record::load(&entry)? else {
        return Ok(None);
    };
    let mut bytes = Zeroizing::new(Vec::new());
    for index in 0..record.count {
        let chunk = Zeroizing::new(
            record
                .chunk(account_id, index)?
                .get_secret()
                .map_err(|_| error())?,
        );
        bytes.extend_from_slice(&chunk);
    }
    let value = std::str::from_utf8(&bytes).map_err(|_| error())?;
    Ok(Some(Secret::new(value.into())))
}

pub(super) fn delete(account_id: &str) -> Result<()> {
    let entry = OsSecretStore::entry(account_id, SecretKind::MailCredential)?;
    if let Ok(Some(record)) = Record::load(&entry) {
        record.remove_chunks(account_id)?;
    }
    remove(&entry)?;
    Ok(())
}

fn remove(entry: &Entry) -> Result<()> {
    match entry.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(error()),
    }
}

fn error() -> CoreError {
    CoreError::Authentication(i18n::pick("无法访问账户凭据，请检查 Windows 凭据管理器权限", "Could not access the account credential. Check Windows Credential Manager permissions.").into())
}
