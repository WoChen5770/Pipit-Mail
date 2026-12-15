use crate::i18n;
use crate::{config::DataPaths, database::Database, CoreError, Result};
use rusqlite::params;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
    sync::{Arc, Mutex},
};

const MAX_EML_BYTES: u64 = 128 * 1024 * 1024;

type Readers = Arc<Mutex<HashMap<String, usize>>>;

#[derive(Clone)]
pub struct BlobStore {
    paths: DataPaths,
    database: Arc<Database>,
    readers: Readers,
}

struct ReadLease {
    readers: Readers,
    key: String,
}

impl Drop for ReadLease {
    fn drop(&mut self) {
        if let Ok(mut readers) = self.readers.lock() {
            if let Some(count) = readers.get_mut(&self.key) {
                *count -= 1;
                if *count == 0 {
                    readers.remove(&self.key);
                }
            }
        }
    }
}

pub struct BlobReader {
    reader: Box<dyn Read + Send>,
    _lease: ReadLease,
}
impl Read for BlobReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buffer)
    }
}

/// Keep this value alive until the metadata reference is committed.
pub struct StoredBlob {
    pub id: String,
    pub size: u64,
    _lease: ReadLease,
}

impl BlobStore {
    pub fn paths(&self) -> &DataPaths {
        &self.paths
    }
    pub fn new(paths: DataPaths, database: Arc<Database>) -> Self {
        Self {
            paths,
            database,
            readers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn lease(&self, key: String) -> Result<ReadLease> {
        let mut readers = self.readers.lock().map_err(|_| {
            CoreError::Internal(
                i18n::pick("文件读取锁不可用", "File access is temporarily unavailable").into(),
            )
        })?;
        *readers.entry(key.clone()).or_default() += 1;
        Ok(ReadLease {
            readers: self.readers.clone(),
            key,
        })
    }

    pub fn store_eml(
        &self,
        account_id: &str,
        message_id: &str,
        year_month: &str,
        raw: &[u8],
    ) -> Result<StoredBlob> {
        validate_uuid(account_id)?;
        validate_uuid(message_id)?;
        validate_month(year_month)?;
        if raw.len() as u64 > MAX_EML_BYTES {
            return Err(CoreError::Storage(
                i18n::pick(
                    "邮件归档文件超过允许的最大大小",
                    "The archived message exceeds the maximum allowed size",
                )
                .into(),
            ));
        }
        let id = format!("blobs/eml/{account_id}/{year_month}/{message_id}.eml.zst");
        let lease = self.lease(format!("eml:{id}"))?;
        let path = self.eml_path(&id)?;
        let mut prepared_temp = None;
        let mut verified_existing = false;
        if path.exists() {
            let bytes = read_bounded(
                zstd::stream::read::Decoder::new(File::open(&path)?)?,
                MAX_EML_BYTES,
            )?;
            if bytes != raw {
                return Err(CoreError::Storage(
                    i18n::pick("邮件原文已存在且内容不同，不能覆盖归档", "The archived message already exists with different content and cannot be overwritten").into(),
                ));
            }
            verified_existing = true;
        } else {
            fs::create_dir_all(path.parent().ok_or_else(|| {
                CoreError::InvalidInput(i18n::pick("归档路径无效", "Invalid archive path").into())
            })?)?;
            let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
            let result = (|| -> Result<()> {
                let file = File::options()
                    .create_new(true)
                    .write(true)
                    .open(&temporary)?;
                let mut encoder = zstd::stream::write::Encoder::new(file, 3)?;
                encoder.write_all(raw)?;
                encoder.finish()?.sync_all()?;
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            result?;
            prepared_temp = Some(temporary);
        }
        let db_result = self.database.with_connection(|connection| {
            if !verified_existing && path.exists() {
                if let Some(temp) = prepared_temp.take() {
                    let _ = fs::remove_file(temp);
                }
                let bytes = read_bounded(
                    zstd::stream::read::Decoder::new(File::open(&path)?)?,
                    MAX_EML_BYTES,
                )?;
                if bytes != raw {
                    return Err(CoreError::Storage(
                        i18n::pick("邮件原文已存在且内容不同，不能覆盖归档", "The archived message already exists with different content and cannot be overwritten").into(),
                    ));
                }
            } else if let Some(temp) = prepared_temp.take() {
                if let Err(error) = fs::rename(&temp, &path) {
                    let _ = fs::remove_file(&temp);
                    return Err(error.into());
                }
            }
            connection.execute("INSERT OR IGNORE INTO eml_blobs(path) VALUES (?1)", [&id])?;
            Ok(())
        });
        if let Some(temp) = prepared_temp {
            let _ = fs::remove_file(temp);
        }
        db_result?;
        Ok(StoredBlob {
            id,
            size: raw.len() as u64,
            _lease: lease,
        })
    }

    pub fn link_eml(&self, message_id: &str, blob: &StoredBlob) -> Result<()> {
        self.eml_path(&blob.id)?;
        self.database.with_connection(|connection| {
            if connection.execute(
                "UPDATE messages SET eml_path=?1 WHERE id=?2",
                params![blob.id, message_id],
            )? == 0
            {
                return Err(CoreError::NotFound(
                    i18n::pick("邮件已不存在", "Message no longer exists").into(),
                ));
            }
            Ok(())
        })
    }

    pub fn open_eml(&self, id: &str) -> Result<BlobReader> {
        let lease = self.lease(format!("eml:{id}"))?;
        let reader = zstd::stream::read::Decoder::new(File::open(self.eml_path(id)?)?)?;
        Ok(BlobReader {
            reader: Box::new(reader),
            _lease: lease,
        })
    }

    pub fn read_eml(&self, id: &str) -> Result<Vec<u8>> {
        read_bounded(self.open_eml(id)?, MAX_EML_BYTES)
    }

    pub fn export_eml(&self, id: &str, destination: &Path) -> Result<u64> {
        let reader = self.open_eml(id)?;
        let mut bounded = reader.take(MAX_EML_BYTES.saturating_add(1));
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .open(destination)?;
        let result = (|| -> Result<u64> {
            let written = io::copy(&mut bounded, &mut file)?;
            if written > MAX_EML_BYTES {
                return Err(CoreError::Storage(
                    i18n::pick(
                        "邮件归档文件超过允许的最大大小",
                        "The archived message exceeds the maximum allowed size",
                    )
                    .into(),
                ));
            }
            file.sync_all()?;
            Ok(written)
        })();
        if result.is_err() {
            drop(file);
            let _ = fs::remove_file(destination);
        }
        result
    }

    pub fn store_attachment(&self, bytes: &[u8]) -> Result<StoredBlob> {
        let id: String = Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let lease = self.lease(format!("attachment:{id}"))?;
        let path = self.attachment_path(&id)?;
        let mut prepared_temp = None;
        let mut verified_existing = false;
        if path.exists() {
            if fs::read(&path)? != bytes {
                return Err(CoreError::Storage(
                    i18n::pick(
                        "附件缓存校验失败，请重新下载",
                        "The cached attachment failed verification. Download it again.",
                    )
                    .into(),
                ));
            }
            verified_existing = true;
        } else {
            fs::create_dir_all(path.parent().ok_or_else(|| {
                CoreError::InvalidInput(
                    i18n::pick("附件路径无效", "Invalid attachment path").into(),
                )
            })?)?;
            let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
            let result = (|| -> Result<()> {
                let mut file = File::options()
                    .create_new(true)
                    .write(true)
                    .open(&temporary)?;
                file.write_all(bytes)?;
                file.sync_all()?;
                Ok(())
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temporary);
            }
            result?;
            prepared_temp = Some(temporary);
        }
        let db_result = self.database.with_connection(|connection| {
            if !verified_existing && path.exists() {
                if let Some(temp) = prepared_temp.take() {
                    let _ = fs::remove_file(temp);
                }
                if fs::read(&path)? != bytes {
                    return Err(CoreError::Storage(
                        i18n::pick(
                            "附件缓存校验失败，请重新下载",
                            "The cached attachment failed verification. Download it again.",
                        )
                        .into(),
                    ));
                }
            } else if let Some(temp) = prepared_temp.take() {
                if let Err(error) = fs::rename(&temp, &path) {
                    let _ = fs::remove_file(&temp);
                    return Err(error.into());
                }
            }
            connection.execute(
                "INSERT OR IGNORE INTO attachment_blobs(sha256, size) VALUES (?1, ?2)",
                params![id, bytes.len() as i64],
            )?;
            Ok(())
        });
        if let Some(temp) = prepared_temp {
            let _ = fs::remove_file(temp);
        }
        db_result?;
        Ok(StoredBlob {
            id,
            size: bytes.len() as u64,
            _lease: lease,
        })
    }

    pub fn link_attachment(&self, attachment_id: &str, blob: &StoredBlob) -> Result<()> {
        self.attachment_path(&blob.id)?;
        self.database.with_connection(|connection| {
            if connection.execute(
                "UPDATE attachments SET sha256=?1, size=?2 WHERE id=?3",
                params![blob.id, blob.size as i64, attachment_id],
            )? == 0
            {
                return Err(CoreError::NotFound(
                    i18n::pick("附件已不存在", "Attachment no longer exists").into(),
                ));
            }
            Ok(())
        })
    }

    pub fn open_attachment(&self, hash: &str) -> Result<BlobReader> {
        let lease = self.lease(format!("attachment:{hash}"))?;
        let reader = File::open(self.attachment_path(hash)?)?;
        Ok(BlobReader {
            reader: Box::new(reader),
            _lease: lease,
        })
    }

    pub fn read_attachment(&self, hash: &str) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        self.open_attachment(hash)?.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    pub fn gc(&self) -> Result<usize> {
        self.database.with_connection(|connection| {
            let readers = self.readers.lock().map_err(|_| {
                CoreError::Internal(
                    i18n::pick("文件读取锁不可用", "File access is temporarily unavailable").into(),
                )
            })?;
            let transaction = connection.transaction()?;
            let eml = transaction
                .prepare("SELECT path FROM eml_blobs WHERE ref_count=0")?
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let attachments = transaction
                .prepare("SELECT sha256 FROM attachment_blobs WHERE ref_count=0")?
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut removed = 0;
            for id in eml {
                if readers
                    .get(&format!("eml:{id}"))
                    .copied()
                    .unwrap_or_default()
                    > 0
                {
                    continue;
                }
                remove_if_present(&self.eml_path(&id)?)?;
                removed += transaction
                    .execute("DELETE FROM eml_blobs WHERE path=?1 AND ref_count=0", [&id])?;
            }
            for id in attachments {
                if readers
                    .get(&format!("attachment:{id}"))
                    .copied()
                    .unwrap_or_default()
                    > 0
                {
                    continue;
                }
                remove_if_present(&self.attachment_path(&id)?)?;
                removed += transaction.execute(
                    "DELETE FROM attachment_blobs WHERE sha256=?1 AND ref_count=0",
                    [&id],
                )?;
            }
            transaction.commit()?;
            Ok(removed)
        })
    }

    fn eml_path(&self, id: &str) -> Result<std::path::PathBuf> {
        let parts: Vec<_> = id.split('/').collect();
        if parts.len() != 5 || parts[0] != "blobs" || parts[1] != "eml" {
            return Err(CoreError::InvalidInput(
                i18n::pick("邮件归档路径无效", "Invalid message archive path").into(),
            ));
        }
        validate_uuid(parts[2])?;
        validate_month(parts[3])?;
        validate_uuid(parts[4].strip_suffix(".eml.zst").ok_or_else(|| {
            CoreError::InvalidInput(
                i18n::pick("邮件归档格式无效", "Invalid message archive format").into(),
            )
        })?)?;
        Ok(self.paths.root.join(id))
    }

    fn attachment_path(&self, hash: &str) -> Result<std::path::PathBuf> {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(CoreError::InvalidInput(
                i18n::pick("附件哈希无效", "Invalid attachment hash").into(),
            ));
        }
        Ok(self
            .paths
            .attachments
            .join(&hash[..2])
            .join(format!("{hash}.bin")))
    }
}

fn validate_uuid(value: &str) -> Result<()> {
    let parsed = uuid::Uuid::parse_str(value).map_err(|_| {
        CoreError::InvalidInput(i18n::pick("记录 ID 无效", "Invalid record ID").into())
    })?;
    if parsed.to_string() != value {
        return Err(CoreError::InvalidInput(
            i18n::pick("记录 ID 格式无效", "Invalid record ID format").into(),
        ));
    }
    Ok(())
}

fn validate_month(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    if bytes.len() != 7
        || bytes[4] != b'-'
        || !bytes[..4].iter().chain(&bytes[5..]).all(u8::is_ascii_digit)
        || !(1..=12).contains(&value[5..].parse::<u32>().unwrap_or(0))
    {
        return Err(CoreError::InvalidInput(
            i18n::pick("归档日期无效", "Invalid archive date").into(),
        ));
    }
    Ok(())
}

fn read_bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(CoreError::Storage(
            i18n::pick(
                "邮件归档文件超过允许的最大大小",
                "The archived message exceeds the maximum allowed size",
            )
            .into(),
        ));
    }
    Ok(bytes)
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, BlobStore, String, String) {
        let directory = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(directory.path()).unwrap();
        let database = Arc::new(Database::open(&paths.database).unwrap());
        let account = uuid::Uuid::new_v4().to_string();
        let message = uuid::Uuid::new_v4().to_string();
        database.with_connection(|connection| {
            connection.execute("INSERT INTO accounts(id,display_name,email,username,provider,auth_type,imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls) VALUES (?1,'Test','test@example.com','test','generic','password','imap.example.com',993,'tls','smtp.example.com',465,'tls')", [&account])?;
            connection.execute("INSERT INTO messages(id,account_id,date) VALUES (?1,?2,0)", params![message, account])?;
            Ok(())
        }).unwrap();
        (directory, BlobStore::new(paths, database), account, message)
    }

    #[test]
    fn eml_roundtrip_export_and_gc_preserve_active_readers() {
        let (directory, store, account, message) = fixture();
        let raw = b"Subject: raw\r\nContent-Type: text/plain; charset=gb18030\r\n\r\n\xb7\xa2\xc6\xb1\x00\xff";
        let blob = store.store_eml(&account, &message, "2026-11", raw).unwrap();
        assert!(blob.id.ends_with(".eml.zst"));
        assert_eq!(store.read_eml(&blob.id).unwrap(), raw);
        assert_eq!(store.gc().unwrap(), 0);
        store.link_eml(&message, &blob).unwrap();
        let export = directory.path().join("export.eml");
        store.export_eml(&blob.id, &export).unwrap();
        assert_eq!(fs::read(export).unwrap(), raw);
        let id = blob.id.clone();
        drop(blob);
        let mut reader = store.open_eml(&id).unwrap();
        store
            .database
            .with_connection(|connection| {
                connection.execute("DELETE FROM accounts WHERE id=?1", [&account])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(store.gc().unwrap(), 0);
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, raw);
        drop(reader);
        assert_eq!(store.gc().unwrap(), 1);
    }

    #[test]
    fn attachment_dedup_and_reference_counting() {
        let (_directory, store, _, message) = fixture();
        let first = store.store_attachment(b"same PDF bytes").unwrap();
        let second = store.store_attachment(b"same PDF bytes").unwrap();
        assert_eq!(first.id, second.id);
        store.database.with_connection(|connection| {
            connection.execute("INSERT INTO attachments(id,message_id,part_id,filename,sha256) VALUES ('a',?1,'1','a.pdf',?2),('b',?1,'2','b.pdf',?2)", params![message, first.id])?;
            let count: i64 = connection.query_row("SELECT ref_count FROM attachment_blobs WHERE sha256=?1", [&first.id], |row| row.get(0))?;
            assert_eq!(count, 2);
            connection.execute("DELETE FROM attachments WHERE id='a'", [])?;
            Ok(())
        }).unwrap();
        drop(second);
        assert_eq!(store.gc().unwrap(), 0);
        store
            .database
            .with_connection(|connection| {
                connection.execute("DELETE FROM attachments", [])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(store.gc().unwrap(), 0);
        drop(first);
        assert_eq!(store.gc().unwrap(), 1);
    }

    #[test]
    fn path_traversal_is_rejected() {
        let (_directory, store, account, message) = fixture();
        assert!(store
            .store_eml(&account, &message, "../evil", b"raw")
            .is_err());
        assert!(store.open_eml("../../config.toml").is_err());
        assert!(store.open_attachment("../../config.toml").is_err());
    }
}
