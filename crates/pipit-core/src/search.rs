use crate::i18n;
use crate::{blobs::BlobStore, database::Database, mailbox::VISIBLE, CoreError, Result};
use chrono::{Local, NaiveDate, TimeZone};
use jieba_rs::{Jieba, TokenizeMode};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    ops::Bound,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};
use tantivy::{
    collector::{Count, DocSetCollector, TopDocs},
    directory::{error::OpenReadError, Directory, DirectoryLock, Lock, MmapDirectory},
    query::{
        AllQuery, BooleanQuery, Occur, Query, QueryParser, RangeQuery, TermQuery, TermSetQuery,
    },
    schema::{
        Field, IndexRecordOption, Schema, TantivyDocument, TextFieldIndexing, TextOptions, Value,
        FAST, INDEXED, STORED, STRING,
    },
    snippet::SnippetGenerator,
    tokenizer::{SimpleTokenizer, Token, TokenStream, Tokenizer, TokenizerManager},
    Index, IndexReader, IndexWriter, Order, TantivyError, Term,
};
use tokio::sync::oneshot;

const WRITER_HEAP_BYTES: usize = 15_000_000;
const WRITER_IDLE_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_POLL_MIN: Duration = Duration::from_millis(250);
const IDLE_POLL_MAX: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct JiebaTokenizer {
    jieba: Arc<OnceLock<Jieba>>,
    query_only: bool,
}
struct Tokens {
    tokens: Vec<Token>,
    cursor: usize,
}

impl TokenStream for Tokens {
    fn advance(&mut self) -> bool {
        if self.cursor == self.tokens.len() {
            false
        } else {
            self.cursor += 1;
            true
        }
    }
    fn token(&self) -> &Token {
        &self.tokens[self.cursor - 1]
    }
    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.cursor - 1]
    }
}

impl Tokenizer for JiebaTokenizer {
    type TokenStream<'a> = Tokens;
    fn token_stream<'a>(&'a mut self, text: &'a str) -> Tokens {
        let offsets: Vec<_> = text
            .char_indices()
            .map(|(offset, _)| offset)
            .chain(std::iter::once(text.len()))
            .collect();
        let mut tokens = Vec::new();
        let jieba = self.jieba.get_or_init(Jieba::new);
        for word in jieba.tokenize(text, TokenizeMode::Search, true) {
            if !word.word.chars().any(char::is_alphanumeric)
                || word.word.len() > 128
                || (self.query_only
                    && word
                        .word
                        .chars()
                        .any(|character| is_cjk(character) || !character.is_alphanumeric()))
            {
                continue;
            }
            tokens.push(Token {
                offset_from: offsets[word.start],
                offset_to: offsets[word.end],
                position: word.start,
                position_length: word.end - word.start,
                text: word.word.to_lowercase(),
            });
        }
        let mut simple = SimpleTokenizer::default();
        let mut stream = simple.token_stream(text);
        while stream.advance() {
            let token = stream.token();
            if token.text.len() > 128 || token.text.chars().any(is_cjk) {
                continue;
            }
            tokens.push(Token {
                offset_from: token.offset_from,
                offset_to: token.offset_to,
                position: offsets
                    .binary_search(&token.offset_from)
                    .unwrap_or_default(),
                position_length: token.text.chars().count(),
                text: token.text.to_lowercase(),
            });
        }
        // Character positions preserve substring search even when Jieba's segmentation
        // changes with context. Query phrases use these same positions.
        if !text.is_ascii() {
            for (position, (offset, character)) in text.char_indices().enumerate() {
                if is_cjk(character) {
                    tokens.push(Token {
                        offset_from: offset,
                        offset_to: offset + character.len_utf8(),
                        position,
                        position_length: 1,
                        text: character.to_string(),
                    });
                }
            }
        }
        tokens.sort_by_key(|token| (token.offset_from, token.offset_to));
        tokens.dedup_by(|a, b| {
            a.offset_from == b.offset_from && a.offset_to == b.offset_to && a.text == b.text
        });
        Tokens { tokens, cursor: 0 }
    }
}

fn is_cjk(character: char) -> bool {
    matches!(character, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{2fa1f}')
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchDocument {
    pub id: String,
    pub account_id: String,
    pub folders: Vec<String>,
    pub subject: String,
    pub sender: String,
    pub recipients: String,
    pub body: String,
    pub attachments: String,
    pub date: i64,
    pub is_read: bool,
    pub is_starred: bool,
    pub has_attachment: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchRequest {
    pub query: String,
    pub account_id: Option<String>,
    pub folder_id: Option<String>,
    pub correspondence: Option<crate::contacts::correspondence::MailScope>,
    pub has_attachment: Option<bool>,
    pub date_from: Option<i64>,
    pub date_to: Option<i64>,
    pub unread_only: bool,
    pub retained_read_ids: Vec<String>,
    pub starred_only: bool,
    pub offset: usize,
    pub limit: usize,
}

impl Default for SearchRequest {
    fn default() -> Self {
        Self {
            query: String::new(),
            account_id: None,
            folder_id: None,
            correspondence: None,
            has_attachment: None,
            date_from: None,
            date_to: None,
            unread_only: false,
            retained_read_ids: Vec::new(),
            starred_only: false,
            offset: 0,
            limit: 100,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub id: String,
    pub score: f32,
    pub snippet: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub total: usize,
    pub rebuilding: bool,
    pub indexing_error: Option<String>,
}

type Reply<T> = oneshot::Sender<Result<T>>;
enum Command {
    Query(SearchRequest, Reply<SearchPage>),
    MatchingIds(SearchRequest, Reply<Vec<String>>),
    Ready(Reply<()>),
    Rebuild(Reply<()>),
    Flush(Reply<()>),
    Shutdown(Reply<()>),
}
struct Inner {
    sender: mpsc::Sender<Command>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
    closed: AtomicBool,
}
#[derive(Clone)]
pub struct SearchHandle {
    inner: Arc<Inner>,
}

impl SearchHandle {
    pub fn start(path: PathBuf, database: Arc<Database>, blobs: BlobStore) -> Result<Self> {
        let process_lock = acquire_process_lock(&path)?;
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("pipit-search".into())
            .spawn(move || {
                let _process_lock = process_lock;
                let mut engine = match SearchEngine::open(&path) {
                    Ok(engine) => {
                        if engine.needs_rebuild {
                            if let Err(error) = enqueue_all(&database) {
                                run_failed_worker(receiver, error.to_string());
                                return;
                            }
                        }
                        engine
                    }
                    Err(error) => {
                        run_failed_worker(receiver, error.to_string());
                        return;
                    }
                };
                let mut waiters: Vec<Reply<()>> = Vec::new();
                let mut indexing_error: Option<String> = None;
                let mut next_index_retry = Instant::now();
                let mut retry_backoff_secs: u64 = 1;
                let mut idle_poll = IDLE_POLL_MIN;
                loop {
                    let pending = has_jobs(&database).unwrap_or(true);
                    let incoming = if pending && indexing_error.is_none() {
                        idle_poll = IDLE_POLL_MIN;
                        match receiver.try_recv() {
                            Ok(command) => Some(command),
                            Err(mpsc::TryRecvError::Empty) => None,
                            Err(mpsc::TryRecvError::Disconnected) => break,
                        }
                    } else {
                        let wait = if engine.writer.is_some() {
                            idle_poll.min(Duration::from_secs(1))
                        } else {
                            idle_poll
                        };
                        match receiver.recv_timeout(wait) {
                            Ok(command) => {
                                idle_poll = IDLE_POLL_MIN;
                                Some(command)
                            }
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                idle_poll = (idle_poll * 2).min(IDLE_POLL_MAX);
                                None
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    };
                    if let Some(command) = incoming {
                        match command {
                            Command::Query(request, reply) => {
                                let result = engine.search(&database, &request).map(|mut page| {
                                    page.rebuilding = pending;
                                    page.indexing_error = indexing_error.clone();
                                    page
                                });
                                let _ = reply.send(result);
                            }
                            Command::MatchingIds(request, reply) => {
                                let _ = reply.send(engine.matching_ids(&database, &request));
                            }
                            Command::Ready(reply) => {
                                if pending {
                                    waiters.push(reply);
                                } else {
                                    let _ = reply.send(Ok(()));
                                }
                            }
                            Command::Rebuild(reply) => {
                                retry_backoff_secs = 1;
                                next_index_retry = Instant::now();
                                idle_poll = IDLE_POLL_MIN;
                                let result = engine
                                    .delete_all_and_flush()
                                    .and_then(|_| enqueue_all(&database));
                                match result {
                                    Ok(()) => {
                                        waiters.push(reply);
                                    }
                                    Err(error) => {
                                        let _ = reply.send(Err(error));
                                    }
                                }
                            }
                            Command::Flush(reply) => {
                                retry_backoff_secs = 1;
                                next_index_retry = Instant::now();
                                let _ = reply.send(engine.flush());
                            }
                            Command::Shutdown(reply) => {
                                let result = engine.flush();
                                engine.release_writer();
                                let _ = reply.send(result);
                                break;
                            }
                        }
                    }
                    if indexing_error.is_none() || Instant::now() >= next_index_retry {
                        match engine.index_pending(&database, &blobs) {
                            Ok(()) => {
                                indexing_error = None;
                                retry_backoff_secs = 1;
                                if matches!(has_jobs(&database), Ok(false)) {
                                    for reply in waiters.drain(..) {
                                        let _ = reply.send(Ok(()));
                                    }
                                    if let Some(quarantine) = engine.quarantine.take() {
                                        let _ = fs::remove_dir_all(quarantine);
                                    }
                                    engine.release_idle_writer(WRITER_IDLE_TIMEOUT);
                                }
                            }
                            Err(error) => {
                                let message = error.to_string();
                                indexing_error = Some(message.clone());
                                next_index_retry =
                                    Instant::now() + Duration::from_secs(retry_backoff_secs);
                                retry_backoff_secs = (retry_backoff_secs * 2).min(60);
                                if let Some(writer) = engine.writer.as_mut() {
                                    let _ = writer.rollback();
                                }
                                engine.release_writer();
                                for reply in waiters.drain(..) {
                                    let _ = reply.send(Err(CoreError::Storage(message.clone())));
                                }
                            }
                        }
                    } else {
                        engine.release_idle_writer(WRITER_IDLE_TIMEOUT);
                    }
                }
                let _ = engine.flush();
                engine.release_writer();
            })?;
        Ok(Self {
            inner: Arc::new(Inner {
                sender,
                worker: Mutex::new(Some(worker)),
                closed: AtomicBool::new(false),
            }),
        })
    }

    async fn request<T>(&self, make: impl FnOnce(Reply<T>) -> Command) -> Result<T> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(CoreError::Internal(
                i18n::pick("搜索引擎已关闭", "The search engine is closed").into(),
            ));
        }
        let (reply, receive) = oneshot::channel();
        self.inner.sender.send(make(reply)).map_err(|_| {
            CoreError::Internal(i18n::pick("搜索线程已结束", "The search worker stopped").into())
        })?;
        receive.await.map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "搜索线程未返回结果",
                    "The search worker did not return a result",
                )
                .into(),
            )
        })?
    }

    pub async fn query(&self, request: SearchRequest) -> Result<SearchPage> {
        self.request(|reply| Command::Query(request, reply)).await
    }
    pub async fn matching_ids(&self, request: SearchRequest) -> Result<Vec<String>> {
        self.request(|reply| Command::MatchingIds(request, reply))
            .await
    }

    pub async fn wait_until_ready(&self) -> Result<()> {
        self.request(Command::Ready).await
    }
    pub async fn rebuild(&self) -> Result<()> {
        self.request(Command::Rebuild).await
    }
    pub async fn flush(&self) -> Result<()> {
        self.request(Command::Flush).await
    }
    pub async fn shutdown(&self) -> Result<()> {
        if self.inner.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let (reply, receive) = oneshot::channel();
        self.inner
            .sender
            .send(Command::Shutdown(reply))
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick("搜索线程已结束", "The search worker stopped").into(),
                )
            })?;
        let result = receive.await.map_err(|_| {
            CoreError::Internal(
                i18n::pick(
                    "搜索线程未返回结果",
                    "The search worker did not return a result",
                )
                .into(),
            )
        })?;
        if let Some(worker) = self
            .inner
            .worker
            .lock()
            .map_err(|_| {
                CoreError::Internal(
                    i18n::pick(
                        "搜索线程锁不可用",
                        "The search worker is temporarily unavailable",
                    )
                    .into(),
                )
            })?
            .take()
        {
            worker.join().map_err(|_| {
                CoreError::Internal(
                    i18n::pick("搜索线程异常结束", "The search worker stopped unexpectedly").into(),
                )
            })?;
        }
        result
    }
}

#[derive(Clone, Copy)]
struct Fields {
    id: Field,
    account: Field,
    folder: Field,
    subject: Field,
    sender: Field,
    recipients: Field,
    body: Field,
    attachment: Field,
    date: Field,
    read: Field,
    starred: Field,
    has_attachment: Field,
}

#[derive(Default)]
struct ParsedQuery {
    text: String,
    has_attachment: Vec<bool>,
    read: Vec<bool>,
    starred: Vec<bool>,
    date_from: Vec<i64>,
    date_to: Vec<i64>,
    accounts: Vec<String>,
}

enum StructuredFilter {
    HasAttachment(bool),
    Read(bool),
    Starred(bool),
    DateFrom(i64),
    DateTo(i64),
    Account(String),
}

struct BuiltQuery {
    query: BooleanQuery,
    has_text: bool,
}

fn invalid_search_filter() -> CoreError {
    CoreError::InvalidInput(
        i18n::pick(
            "筛选条件无效。支持 has:attachment、is:unread、is:read、is:starred、before:YYYY-MM-DD 和 after:YYYY-MM-DD",
            "Invalid filter. Use has:attachment, is:unread, is:read, is:starred, before:YYYY-MM-DD, or after:YYYY-MM-DD",
        )
        .into(),
    )
}

fn query_token_spans(query: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = None;
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in query.char_indices() {
        if start.is_none() {
            if character.is_whitespace() {
                continue;
            }
            start = Some(index);
        }
        if escaped {
            escaped = false;
            continue;
        }
        if character == '\\' {
            escaped = true;
            continue;
        }
        if character == '"' {
            quoted = !quoted;
            continue;
        }
        if character.is_whitespace() && !quoted {
            spans.push((start.take().expect("token start"), index));
        }
    }
    if let Some(start) = start {
        spans.push((start, query.len()));
    }
    spans
}

fn local_day_start(date: NaiveDate) -> Result<i64> {
    for hour in 0..4 {
        let Some(naive) = date.and_hms_opt(hour, 0, 0) else {
            continue;
        };
        if let Some(local) = Local.from_local_datetime(&naive).earliest() {
            return Ok(local.timestamp());
        }
    }
    Err(invalid_search_filter())
}

fn parse_filter_date(value: &str) -> Result<i64> {
    let date = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .filter(|date| date.format("%Y-%m-%d").to_string() == value)
        .ok_or_else(invalid_search_filter)?;
    local_day_start(date)
}

fn parse_filter_token(token: &str) -> Result<Option<StructuredFilter>> {
    let (negated, body) = match token.strip_prefix('-') {
        Some(body) => (true, body),
        None => (false, token),
    };
    let Some((field, value)) = body.split_once(':') else {
        return Ok(None);
    };
    match field.to_ascii_lowercase().as_str() {
        "has" => match value.to_ascii_lowercase().as_str() {
            "attachment" => Ok(Some(StructuredFilter::HasAttachment(!negated))),
            _ => Err(invalid_search_filter()),
        },
        "is" => match value.to_ascii_lowercase().as_str() {
            "unread" => Ok(Some(StructuredFilter::Read(negated))),
            "read" => Ok(Some(StructuredFilter::Read(!negated))),
            "starred" => Ok(Some(StructuredFilter::Starred(!negated))),
            _ => Err(invalid_search_filter()),
        },
        "before" | "after" => {
            if negated {
                return Err(invalid_search_filter());
            }
            let timestamp = parse_filter_date(value)?;
            if field.eq_ignore_ascii_case("after") {
                Ok(Some(StructuredFilter::DateFrom(timestamp)))
            } else {
                Ok(Some(StructuredFilter::DateTo(timestamp)))
            }
        }
        "account" => {
            if negated {
                return Err(invalid_search_filter());
            }
            let value = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .unwrap_or(value);
            if value.is_empty() {
                return Err(invalid_search_filter());
            }
            Ok(Some(StructuredFilter::Account(value.to_owned())))
        }
        _ => Ok(None),
    }
}

fn parse_structured_query(query: &str) -> Result<ParsedQuery> {
    let mut parsed = ParsedQuery::default();
    let mut cursor = 0;
    for (start, end) in query_token_spans(query) {
        let token = &query[start..end];
        let Some(filter) = parse_filter_token(token)? else {
            continue;
        };
        parsed.text.push_str(&query[cursor..start]);
        cursor = end;
        match filter {
            StructuredFilter::HasAttachment(value) => parsed.has_attachment.push(value),
            StructuredFilter::Read(value) => parsed.read.push(value),
            StructuredFilter::Starred(value) => parsed.starred.push(value),
            StructuredFilter::DateFrom(value) => parsed.date_from.push(value),
            StructuredFilter::DateTo(value) => parsed.date_to.push(value),
            StructuredFilter::Account(value) => parsed.accounts.push(value),
        }
    }
    parsed.text.push_str(&query[cursor..]);
    parsed.text = parsed.text.trim().to_owned();
    Ok(parsed)
}

fn resolve_account_filter(database: &Database, value: &str) -> Result<Vec<String>> {
    let ids = database.with_connection(|connection| {
        let mut statement = connection.prepare_cached(
            "SELECT id FROM accounts WHERE id=?1 OR lower(email)=lower(?1) ORDER BY id",
        )?;
        let rows = statement.query_map([value], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;
    if ids.is_empty() {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "找不到筛选的邮箱账号",
                "The filtered mail account was not found",
            )
            .into(),
        ));
    }
    Ok(ids)
}

fn push_bool_clause(clauses: &mut Vec<(Occur, Box<dyn Query>)>, field: Field, value: bool) {
    clauses.push((
        Occur::Must,
        Box::new(TermQuery::new(
            Term::from_field_bool(field, value),
            IndexRecordOption::Basic,
        )),
    ));
}

fn push_unread_clause(
    clauses: &mut Vec<(Occur, Box<dyn Query>)>,
    fields: &Fields,
    retained_read_ids: &[String],
) {
    let unread = Term::from_field_bool(fields.read, false);
    let filter: Box<dyn Query> = if retained_read_ids.is_empty() {
        Box::new(TermQuery::new(unread, IndexRecordOption::Basic))
    } else {
        let retained = retained_read_ids
            .iter()
            .map(|id| Term::from_field_text(fields.id, id));
        Box::new(TermSetQuery::new(std::iter::once(unread).chain(retained)))
    };
    clauses.push((Occur::Must, filter));
}

fn push_date_clause(
    clauses: &mut Vec<(Occur, Box<dyn Query>)>,
    field: Field,
    date_from: Option<i64>,
    date_to: Option<i64>,
) {
    let lower = date_from
        .map(|value| Bound::Included(Term::from_field_i64(field, value)))
        .unwrap_or(Bound::Unbounded);
    let upper = date_to
        .map(|value| Bound::Excluded(Term::from_field_i64(field, value)))
        .unwrap_or(Bound::Unbounded);
    clauses.push((Occur::Must, Box::new(RangeQuery::new(lower, upper))));
}

struct SearchEngine {
    index: Index,
    reader: IndexReader,
    writer: Option<IndexWriter>,
    writer_idle_since: Option<Instant>,
    #[cfg(test)]
    jieba: Arc<OnceLock<Jieba>>,
    fields: Fields,
    query_tokenizers: TokenizerManager,
    needs_rebuild: bool,
    quarantine: Option<PathBuf>,
}

fn schema() -> (Schema, Fields) {
    let mut builder = Schema::builder();
    let text = TextOptions::default()
        .set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer("jieba")
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        )
        .set_stored();
    let fields = Fields {
        id: builder.add_text_field("id", STRING | STORED),
        account: builder.add_text_field("account", STRING),
        folder: builder.add_text_field("folder", STRING),
        subject: builder.add_text_field("subject", text.clone()),
        sender: builder.add_text_field("from", text.clone()),
        recipients: builder.add_text_field("to", text.clone()),
        body: builder.add_text_field("body", text.clone()),
        attachment: builder.add_text_field("attachment", text),
        date: builder.add_i64_field("date", FAST | INDEXED),
        read: builder.add_bool_field("read", INDEXED),
        starred: builder.add_bool_field("starred", INDEXED),
        has_attachment: builder.add_bool_field("has_attachment", INDEXED),
    };
    (builder.build(), fields)
}

impl SearchEngine {
    fn open(path: &Path) -> Result<Self> {
        Self::open_inner(path, true)
    }

    fn open_inner(path: &Path, allow_recover: bool) -> Result<Self> {
        fs::create_dir_all(path)?;
        let (schema, fields) = schema();
        let missing = !path.join("meta.json").exists();
        let mut quarantine = None;
        let index_result = if missing {
            Index::create_in_dir(path, schema.clone())
        } else {
            Index::open_in_dir(path).and_then(|index| {
                if index.schema() == schema {
                    Ok(index)
                } else {
                    Err(TantivyError::SchemaError(
                        i18n::pick("索引格式需要重建", "The search index needs to be rebuilt")
                            .into(),
                    ))
                }
            })
        };
        let (index, needs_rebuild) = match index_result {
            Ok(index) => (index, missing),
            Err(error) if allow_recover && recoverable(&error) => {
                let backup = path.with_extension(format!("corrupt-{}", uuid::Uuid::new_v4()));
                fs::rename(path, &backup)?;
                fs::create_dir_all(path)?;
                quarantine = Some(backup);
                (
                    Index::create_in_dir(path, schema).map_err(search_error)?,
                    true,
                )
            }
            Err(error) => return Err(search_error(error)),
        };
        let jieba = Arc::new(OnceLock::new());
        index.tokenizers().register(
            "jieba",
            JiebaTokenizer {
                jieba: jieba.clone(),
                query_only: false,
            },
        );
        let query_tokenizers = TokenizerManager::default();
        query_tokenizers.register(
            "jieba",
            JiebaTokenizer {
                jieba: jieba.clone(),
                query_only: true,
            },
        );
        let reader = match index.reader() {
            Ok(reader) => reader,
            Err(error) if allow_recover && recoverable(&error) => {
                drop(index);
                let backup = path.with_extension(format!("corrupt-{}", uuid::Uuid::new_v4()));
                fs::rename(path, &backup)?;
                fs::create_dir_all(path)?;
                let mut fresh = Self::open_inner(path, false)?;
                fresh.quarantine = Some(backup);
                return Ok(fresh);
            }
            Err(error) => return Err(search_error(error)),
        };
        Ok(Self {
            index,
            reader,
            writer: None,
            writer_idle_since: None,
            #[cfg(test)]
            jieba,
            fields,
            query_tokenizers,
            needs_rebuild,
            quarantine,
        })
    }

    fn ensure_writer(&mut self) -> Result<&mut IndexWriter> {
        self.writer_idle_since = None;
        if self.writer.is_none() {
            let writer = self
                .index
                .writer_with_num_threads(1, WRITER_HEAP_BYTES)
                .map_err(search_error)?;
            self.writer = Some(writer);
        }
        Ok(self.writer.as_mut().expect("search writer initialized"))
    }

    fn release_writer(&mut self) {
        self.writer = None;
        self.writer_idle_since = None;
    }

    fn release_idle_writer(&mut self, idle_after: Duration) {
        if self.writer.is_some()
            && self
                .writer_idle_since
                .is_some_and(|since| since.elapsed() >= idle_after)
        {
            self.release_writer();
        }
    }

    fn delete_all_and_flush(&mut self) -> Result<()> {
        self.ensure_writer()?
            .delete_all_documents()
            .map_err(search_error)?;
        self.flush()
    }

    fn flush(&mut self) -> Result<()> {
        if let Some(writer) = self.writer.as_mut() {
            writer.commit().map_err(search_error)?;
            self.reader.reload().map_err(search_error)?;
            self.writer_idle_since = Some(Instant::now());
        }
        Ok(())
    }

    fn index_pending(&mut self, database: &Database, blobs: &BlobStore) -> Result<()> {
        let snapshots = database.with_connection(|connection| {
            let jobs = connection
                .prepare_cached("SELECT message_id, revision FROM search_jobs LIMIT 500")?
                .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let mut doc_stmt = connection.prepare_cached("SELECT m.id,m.account_id,m.subject,m.sender_name,m.sender_address,m.to_json,m.cc_json,m.body_text,m.date,m.is_read,m.is_starred,m.has_attachments,m.eml_path,COALESCE((SELECT group_concat(filename,' ') FROM attachments WHERE message_id=m.id),''),COALESCE((SELECT group_concat(folder_id,' ') FROM (SELECT folder_id FROM message_folders WHERE message_id=m.id AND folder_id IS NOT m.move_from UNION SELECT m.move_to WHERE m.move_to IS NOT NULL)),'') FROM messages m WHERE m.id=?1 AND m.is_deleted=0")?;
            let mut snapshots = Vec::with_capacity(jobs.len());
            for (id, revision) in jobs {
                let document = doc_stmt.query_row([&id], |row| {
                    Ok((SearchDocument { id: row.get(0)?, account_id: row.get(1)?, subject: row.get(2)?, sender: format!("{} {}", row.get::<_, String>(3)?, row.get::<_, String>(4)?), recipients: format!("{} {}", recipients_text(&row.get::<_, String>(5)?), recipients_text(&row.get::<_, String>(6)?)), body: row.get(7)?, date: row.get(8)?, is_read: row.get(9)?, is_starred: row.get(10)?, has_attachment: row.get(11)?, attachments: row.get(13)?, folders: row.get::<_, String>(14)?.split_whitespace().map(str::to_owned).collect() }, row.get::<_, Option<String>>(12)?))
                }).optional()?;
                snapshots.push((id, revision, document));
            }
            Ok(snapshots)
        })?;
        if snapshots.is_empty() {
            return Ok(());
        }
        let fields = self.fields;
        self.ensure_writer()?;
        for (id, _, snapshot) in &snapshots {
            let writer = self.writer.as_mut().expect("search writer initialized");
            writer.delete_term(Term::from_field_text(fields.id, id));
            if let Some((source, eml_path)) = snapshot {
                let mut source = source.clone();
                if source.body.is_empty() {
                    if let Some(path) = eml_path {
                        if let Ok(raw) = blobs.read_eml(path) {
                            if let Some(parsed) = mail_parser::MessageParser::default().parse(&raw)
                            {
                                let body = crate::reader::extract_body_text(&parsed);
                                if !body.is_empty() {
                                    source.body = body;
                                }
                            }
                        }
                    }
                }
                let mut document = TantivyDocument::new();
                for (field, text) in [
                    (fields.id, &source.id),
                    (fields.account, &source.account_id),
                    (fields.subject, &source.subject),
                    (fields.sender, &source.sender),
                    (fields.recipients, &source.recipients),
                    (fields.body, &source.body),
                    (fields.attachment, &source.attachments),
                ] {
                    document.add_text(field, text);
                }
                for folder in source.folders {
                    document.add_text(fields.folder, folder);
                }
                document.add_i64(fields.date, source.date);
                document.add_bool(fields.read, source.is_read);
                document.add_bool(fields.starred, source.is_starred);
                document.add_bool(fields.has_attachment, source.has_attachment);
                writer.add_document(document).map_err(search_error)?;
            }
        }
        self.flush()?;
        database.with_connection(|connection| {
            let transaction = connection.transaction()?;
            {
                let mut delete_stmt = transaction.prepare_cached(
                    "DELETE FROM search_jobs WHERE message_id=?1 AND revision=?2",
                )?;
                for (id, revision, _) in snapshots {
                    delete_stmt.execute(params![id, revision])?;
                }
            }
            transaction.commit()?;
            Ok(())
        })
    }

    fn build_query(&self, database: &Database, request: &SearchRequest) -> Result<BuiltQuery> {
        if request.query.len() > 4096 {
            return Err(CoreError::InvalidInput(
                i18n::pick("搜索条件过长", "The search query is too long").into(),
            ));
        }
        let parsed = parse_structured_query(&request.query)?;
        let fields = self.fields;
        let mut parser = QueryParser::new(
            self.index.schema(),
            vec![
                fields.subject,
                fields.sender,
                fields.recipients,
                fields.body,
                fields.attachment,
            ],
            self.query_tokenizers.clone(),
        );
        parser.set_conjunction_by_default();
        parser.set_field_boost(fields.subject, 2.5);
        parser.set_field_boost(fields.attachment, 2.0);
        let has_text = !parsed.text.is_empty();
        let base: Box<dyn Query> = if !has_text {
            Box::new(AllQuery)
        } else {
            parser.parse_query(&parsed.text).map_err(|_| {
                CoreError::InvalidInput(
                    i18n::pick(
                        "搜索语法无效，可使用 subject:发票 或 from:alice",
                        "Invalid search syntax. Try subject:invoice or from:alice",
                    )
                    .into(),
                )
            })?
        };
        let mut clauses = vec![(Occur::Must, base)];
        // SQLite owns draft visibility even while the index still contains the old document.
        // Drive mirrored-draft exclusions from the small draft tables instead of scanning all
        // messages with 6 correlated NOT EXISTS subqueries.
        let hidden = database.with_connection(|db| {
            let mut statement = db.prepare_cached(&format!(
                "SELECT m.id FROM messages m
                 WHERE (?1 IS NULL OR m.account_id=?1) AND NOT ({VISIBLE})
                 UNION
                 SELECT m.id FROM draft_mirrors dm
                 JOIN messages m ON m.account_id=dm.account_id
                   AND lower(trim(m.message_id_header,'<> '))=dm.message_id
                 WHERE (?1 IS NULL OR dm.account_id=?1)
                 UNION
                 SELECT m.id FROM drafts d JOIN messages m ON m.id=d.remote_cache_id AND m.account_id=d.account_id
                 WHERE d.remote_cache_id IS NOT NULL AND (?1 IS NULL OR d.account_id=?1)
                 UNION
                 SELECT m.id FROM drafts d JOIN messages m ON m.id=d.conflict_message_id AND m.account_id=d.account_id
                 WHERE d.conflict_message_id IS NOT NULL AND (?1 IS NULL OR d.account_id=?1)
                 UNION
                 SELECT m.id FROM drafts d
                 JOIN messages m ON m.account_id=d.account_id AND m.provider_message_id=d.remote_provider_id
                 WHERE d.remote_provider_id IS NOT NULL AND (?1 IS NULL OR d.account_id=?1)
                 UNION
                 SELECT m.id FROM drafts d
                 JOIN messages m ON m.account_id=d.account_id
                   AND d.id=substr(m.message_id_header,1,36)
                   AND (m.message_id_header=d.id || '@draft.pipit.local'
                        OR m.message_id_header GLOB d.id || '-[0-9]*@draft.pipit.local')
                 WHERE (?1 IS NULL OR d.account_id=?1)
                 UNION
                 SELECT mf.message_id FROM drafts d
                 JOIN message_folders mf ON mf.folder_id=d.remote_folder_id
                   AND mf.uid=d.remote_uid AND mf.uidvalidity=d.remote_uidvalidity
                 JOIN messages m ON m.id=mf.message_id AND m.account_id=d.account_id
                 WHERE d.remote_folder_id IS NOT NULL AND (?1 IS NULL OR d.account_id=?1)
                 UNION
                 SELECT mf.message_id FROM draft_cleanup dc
                 JOIN message_folders mf ON mf.folder_id=dc.folder_id
                   AND mf.uid=dc.uid AND mf.uidvalidity=dc.uidvalidity
                 JOIN messages m ON m.id=mf.message_id AND m.account_id=dc.account_id
                 WHERE (?1 IS NULL OR dc.account_id=?1)
                 UNION
                 SELECT j.message_id FROM search_jobs j
                 WHERE NOT EXISTS (SELECT 1 FROM messages m WHERE m.id=j.message_id)"
            ))?;
            let rows = statement.query_map([&request.account_id], |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })?;
        if !hidden.is_empty() {
            clauses.push((
                Occur::MustNot,
                Box::new(TermSetQuery::new(
                    hidden.iter().map(|id| Term::from_field_text(fields.id, id)),
                )),
            ));
        }
        if let Some(account_id) = &request.account_id {
            clauses.push((
                Occur::Must,
                Box::new(TermQuery::new(
                    Term::from_field_text(fields.account, account_id),
                    IndexRecordOption::Basic,
                )),
            ));
        }
        if let Some(scope) = &request.correspondence {
            let ids = crate::contacts::correspondence::search_ids(database, scope)?;
            clauses.push((
                Occur::Must,
                Box::new(TermSetQuery::new(
                    ids.iter().map(|id| Term::from_field_text(fields.id, id)),
                )),
            ));
        } else {
            if let Some(folder_id) = &request.folder_id {
                clauses.push((
                    Occur::Must,
                    Box::new(TermQuery::new(
                        Term::from_field_text(fields.folder, folder_id),
                        IndexRecordOption::Basic,
                    )),
                ));
            }
            if request.unread_only {
                push_unread_clause(&mut clauses, &fields, &request.retained_read_ids);
            }
            if request.starred_only {
                push_bool_clause(&mut clauses, fields.starred, true);
            }
        }
        if let Some(has_attachment) = request.has_attachment {
            push_bool_clause(&mut clauses, fields.has_attachment, has_attachment);
        }
        if request.date_from.is_some() || request.date_to.is_some() {
            push_date_clause(
                &mut clauses,
                fields.date,
                request.date_from,
                request.date_to,
            );
        }
        for has_attachment in &parsed.has_attachment {
            push_bool_clause(&mut clauses, fields.has_attachment, *has_attachment);
        }
        for read in &parsed.read {
            if *read {
                push_bool_clause(&mut clauses, fields.read, true);
            } else {
                push_unread_clause(&mut clauses, &fields, &request.retained_read_ids);
            }
        }
        for starred in &parsed.starred {
            push_bool_clause(&mut clauses, fields.starred, *starred);
        }
        for date_from in &parsed.date_from {
            push_date_clause(&mut clauses, fields.date, Some(*date_from), None);
        }
        for date_to in &parsed.date_to {
            push_date_clause(&mut clauses, fields.date, None, Some(*date_to));
        }
        for account in &parsed.accounts {
            let ids = resolve_account_filter(database, account)?;
            let filter: Box<dyn Query> = if ids.len() == 1 {
                Box::new(TermQuery::new(
                    Term::from_field_text(fields.account, &ids[0]),
                    IndexRecordOption::Basic,
                ))
            } else {
                Box::new(TermSetQuery::new(
                    ids.iter()
                        .map(|id| Term::from_field_text(fields.account, id)),
                ))
            };
            clauses.push((Occur::Must, filter));
        }
        Ok(BuiltQuery {
            query: BooleanQuery::new(clauses),
            has_text,
        })
    }

    fn matching_ids(&self, database: &Database, request: &SearchRequest) -> Result<Vec<String>> {
        let query = self.build_query(database, request)?.query;
        let searcher = self.reader.searcher();
        let addresses = searcher
            .search(&query, &DocSetCollector)
            .map_err(search_error)?;
        let mut addresses: Vec<_> = addresses.into_iter().collect();
        addresses.sort_unstable_by_key(|address| (address.segment_ord, address.doc_id));
        let mut ids = Vec::with_capacity(addresses.len());
        for address in addresses {
            let document: TantivyDocument = searcher.doc(address).map_err(search_error)?;
            if let Some(id) = document
                .get_first(self.fields.id)
                .and_then(|value| value.as_str())
            {
                ids.push(id.to_owned());
            }
        }
        Ok(ids)
    }

    fn search(&self, database: &Database, request: &SearchRequest) -> Result<SearchPage> {
        let built = self.build_query(database, request)?;
        let query = built.query;
        let fields = self.fields;
        let searcher = self.reader.searcher();
        let collector =
            TopDocs::with_limit(request.limit.clamp(1, 200)).and_offset(request.offset.min(50_000));
        let (total, addresses) = if !built.has_text {
            let (count, docs) = searcher
                .search(
                    &query,
                    &(
                        Count,
                        collector.order_by_fast_field::<i64>("date", Order::Desc),
                    ),
                )
                .map_err(search_error)?;
            (
                count,
                docs.into_iter()
                    .map(|(_, address)| (0.0, address))
                    .collect::<Vec<_>>(),
            )
        } else {
            searcher
                .search(&query, &(Count, collector))
                .map_err(search_error)?
        };
        let mut snippets =
            SnippetGenerator::create(&searcher, &query, fields.body).map_err(search_error)?;
        snippets.set_max_num_chars(150);
        let mut subjects =
            SnippetGenerator::create(&searcher, &query, fields.subject).map_err(search_error)?;
        subjects.set_max_num_chars(150);
        let mut hits = Vec::with_capacity(addresses.len());
        for (score, address) in addresses {
            let document: TantivyDocument = searcher.doc(address).map_err(search_error)?;
            let id = document
                .get_first(fields.id)
                .and_then(|value| value.as_str())
                .unwrap_or_default()
                .to_owned();
            let snippet = snippets.snippet_from_doc(&document).to_html();
            let snippet = if snippet.is_empty() {
                subjects.snippet_from_doc(&document).to_html()
            } else {
                snippet
            };
            hits.push(SearchHit { id, score, snippet });
        }
        Ok(SearchPage {
            hits,
            total,
            rebuilding: false,
            indexing_error: None,
        })
    }
}

fn acquire_process_lock(path: &Path) -> Result<DirectoryLock> {
    fs::create_dir_all(path)?;
    let lock_dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    fs::create_dir_all(lock_dir)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("search");
    let lock = Lock {
        filepath: PathBuf::from(format!(".{file_name}.lock")),
        is_blocking: false,
    };
    let directory = MmapDirectory::open(lock_dir).map_err(|error| {
        CoreError::Storage(i18n::format!(
            "搜索索引操作失败：{error}",
            "Search index operation failed: {error}"
        ))
    })?;
    directory.acquire_lock(&lock).map_err(|_| {
        CoreError::Storage(
            i18n::pick(
                "搜索索引正在由另一个 Pipit Mail 进程使用",
                "The search index is in use by another Pipit Mail process",
            )
            .into(),
        )
    })
}

fn run_failed_worker(receiver: mpsc::Receiver<Command>, message: String) {
    while let Ok(command) = receiver.recv() {
        let error = || CoreError::Storage(message.clone());
        match command {
            Command::Query(_, reply) => {
                let _ = reply.send(Err(error()));
            }
            Command::MatchingIds(_, reply) => {
                let _ = reply.send(Err(error()));
            }
            Command::Ready(reply) | Command::Rebuild(reply) | Command::Flush(reply) => {
                let _ = reply.send(Err(error()));
            }
            Command::Shutdown(reply) => {
                let _ = reply.send(Ok(()));
                break;
            }
        }
    }
}

fn recipients_text(value: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(value) {
        Ok(serde_json::Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| {
                item.as_object().map(|object| {
                    object
                        .values()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ")
                })
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn enqueue_all(database: &Database) -> Result<()> {
    database.with_connection(|connection| {
        connection.execute("INSERT INTO search_jobs(message_id) SELECT id FROM messages WHERE 1 ON CONFLICT(message_id) DO UPDATE SET revision=revision+1", [])?;
        Ok(())
    })
}
fn has_jobs(database: &Database) -> Result<bool> {
    database.with_connection(|connection| {
        Ok(
            connection.query_row("SELECT EXISTS(SELECT 1 FROM search_jobs)", [], |row| {
                row.get(0)
            })?,
        )
    })
}
fn search_error(error: TantivyError) -> CoreError {
    if matches!(error, TantivyError::LockFailure(_, _)) {
        CoreError::Storage(
            i18n::pick(
                "搜索索引正在由另一个 Pipit Mail 进程使用",
                "The search index is in use by another Pipit Mail process",
            )
            .into(),
        )
    } else {
        CoreError::Storage(i18n::format!(
            "搜索索引操作失败：{error}",
            "Search index operation failed: {error}"
        ))
    }
}
fn recoverable(error: &TantivyError) -> bool {
    match error {
        TantivyError::DataCorruption(_)
        | TantivyError::IncompatibleIndex(_)
        | TantivyError::SchemaError(_) => true,
        TantivyError::IoError(error) => matches!(
            error.kind(),
            io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::NotFound
        ),
        TantivyError::OpenReadError(
            OpenReadError::FileDoesNotExist(_) | OpenReadError::IncompatibleIndex(_),
        ) => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DataPaths;

    fn fixture() -> (
        tempfile::TempDir,
        DataPaths,
        Arc<Database>,
        BlobStore,
        String,
        String,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let paths = DataPaths::initialize(directory.path()).unwrap();
        let database = Arc::new(Database::open(&paths.database).unwrap());
        let account = uuid::Uuid::new_v4().to_string();
        let message = uuid::Uuid::new_v4().to_string();
        database.with_connection(|connection| {
            connection.execute("INSERT INTO accounts(id,display_name,email,username,provider,auth_type,imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls) VALUES (?1,'Test','alice@example.com','alice','generic','password','imap.example.com',993,'tls','smtp.example.com',465,'tls')", [&account])?;
            connection.execute("INSERT INTO messages(id,account_id,subject,sender_address,date,body_text,has_attachments) VALUES (?1,?2,'本月报销','alice@example.com',100,'Invoice <img src=x onerror=alert(1)> 发票准备好了',1)", params![message, account])?;
            connection.execute("INSERT INTO folders(id,account_id,name,role) VALUES ('inbox',?1,'INBOX','inbox')", [&account])?;
            connection.execute("INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity) VALUES (?1,'inbox',1,10)", [&message])?;
            connection.execute("INSERT INTO attachments(id,message_id,part_id,filename) VALUES ('attachment',?1,'1','项目合同-invoice.pdf')", [&message])?;
            Ok(())
        }).unwrap();
        let blobs = BlobStore::new(paths.clone(), database.clone());
        (directory, paths, database, blobs, account, message)
    }

    #[test]
    fn structured_query_parser_preserves_text_and_extracts_filters() {
        let parsed = parse_structured_query(
            r#"发票 has:attachment -has:attachment is:read -is:starred after:2026-01-02 before:2026-02-03 account:"alice@example.com" "has:attachment""#,
        )
        .unwrap();
        assert_eq!(
            parsed.text.split_whitespace().collect::<Vec<_>>(),
            ["发票", r#""has:attachment""#]
        );
        assert_eq!(parsed.has_attachment, [true, false]);
        assert_eq!(parsed.read, [true]);
        assert_eq!(parsed.starred, [false]);
        assert_eq!(
            parsed.date_from,
            [local_day_start(NaiveDate::from_ymd_opt(2026, 1, 2).unwrap()).unwrap()]
        );
        assert_eq!(
            parsed.date_to,
            [local_day_start(NaiveDate::from_ymd_opt(2026, 2, 3).unwrap()).unwrap()]
        );
        assert_eq!(parsed.accounts, ["alice@example.com"]);
        assert!(parse_structured_query("before:2026-02-30").is_err());
        assert!(parse_structured_query("is:important").is_err());
    }

    #[test]
    fn structured_filters_combine_with_existing_search_scope() {
        let (_directory, paths, database, blobs, account, message) = fixture();
        let day = local_day_start(NaiveDate::from_ymd_opt(2026, 1, 15).unwrap()).unwrap();
        let next_day = local_day_start(NaiveDate::from_ymd_opt(2026, 1, 16).unwrap()).unwrap();
        database
            .with_connection(|connection| {
                connection.execute(
                    "UPDATE messages SET date=?1,is_read=0,is_starred=1 WHERE id=?2",
                    params![day + 43_200, message],
                )?;
                Ok(())
            })
            .unwrap();
        let mut search = SearchEngine::open(&paths.search_index).unwrap();
        search.index_pending(&database, &blobs).unwrap();

        for query in [
            "has:attachment",
            "is:unread",
            "is:starred",
            "after:2026-01-15 before:2026-01-16",
            "account:alice@example.com",
            "has:attachment 发票",
        ] {
            let page = search
                .search(
                    &database,
                    &SearchRequest {
                        query: query.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(page.total, 1, "query: {query}");
            assert_eq!(page.hits[0].id, message);
        }
        for query in [
            "-has:attachment",
            "is:read",
            "-is:starred",
            "before:2026-01-15",
            "after:2026-01-16",
            "has:attachment -has:attachment",
        ] {
            let page = search
                .search(
                    &database,
                    &SearchRequest {
                        query: query.into(),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(page.total, 0, "query: {query}");
        }
        assert_eq!(
            search
                .search(
                    &database,
                    &SearchRequest {
                        query: "发票".into(),
                        has_attachment: Some(false),
                        ..Default::default()
                    },
                )
                .unwrap()
                .total,
            0
        );
        assert_eq!(
            search
                .search(
                    &database,
                    &SearchRequest {
                        query: "发票".into(),
                        has_attachment: Some(true),
                        date_from: Some(day),
                        date_to: Some(next_day),
                        account_id: Some(account.clone()),
                        ..Default::default()
                    },
                )
                .unwrap()
                .total,
            1
        );
        assert_eq!(
            search
                .search(
                    &database,
                    &SearchRequest {
                        query: "发票".into(),
                        date_from: Some(next_day),
                        date_to: Some(day),
                        ..Default::default()
                    },
                )
                .unwrap()
                .total,
            0
        );
        assert!(search
            .search(
                &database,
                &SearchRequest {
                    query: "account:missing@example.com".into(),
                    ..Default::default()
                },
            )
            .is_err());
    }

    #[test]
    fn draft_header_visibility_matches_mailbox_before_reindexing() {
        let (_directory, paths, database, blobs, account, message) = fixture();
        let mut search = SearchEngine::open(&paths.search_index).unwrap();
        search.index_pending(&database, &blobs).unwrap();
        let request = SearchRequest {
            query: "报销".into(),
            limit: 1,
            ..Default::default()
        };
        let uuid = uuid::Uuid::new_v4();
        for draft in [uuid.to_string(), uuid.simple().to_string()] {
            database
                .with_connection(|db| {
                    db.execute(
                        "INSERT INTO drafts(id,account_id) VALUES (?1,?2)",
                        params![draft, account],
                    )?;
                    Ok(())
                })
                .unwrap();
            for suffix in ["", "-1"] {
                let visible = database
                    .with_connection(|db| {
                        db.execute(
                            "UPDATE messages SET message_id_header=?1 WHERE id=?2",
                            params![format!("{draft}{suffix}@draft.pipit.local"), message],
                        )?;
                        Ok(db.query_row(
                            &format!(
                                "SELECT count(*) FROM messages m WHERE {VISIBLE} AND {}",
                                crate::mailbox::NOT_MIRRORED_DRAFT
                            ),
                            [],
                            |row| row.get::<_, usize>(0),
                        )?)
                    })
                    .unwrap();
                assert_eq!(
                    search.matching_ids(&database, &request).unwrap().len(),
                    visible
                );
            }
        }
    }

    #[test]
    fn cached_draft_retirement_filters_hits_counts_and_selection_before_index_updates() {
        let (_directory, paths, database, blobs, account, message) = fixture();
        let other = "other";
        let header = "a-draft@example.test";
        database.with_connection(|db| {
            db.execute(
                "INSERT INTO accounts(id,display_name,email,username,provider,auth_type,
                    imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls)
                 SELECT ?1,display_name,email,username,provider,auth_type,
                    imap_host,imap_port,imap_tls,smtp_host,smtp_port,smtp_tls FROM accounts WHERE id=?2",
                params![other, account],
            )?;
            db.execute(
                "UPDATE messages SET message_id_header=?1 WHERE id=?2",
                params![header, message],
            )?;
            db.execute(
                "INSERT INTO messages(id,account_id,message_id_header,subject,date) VALUES
                    ('other-mail',?1,?2,'本月报销',90),('remote-draft',?3,'remote@example.test','本月报销',80)",
                params![other, header, account],
            )?;
            db.execute(
                "INSERT INTO folders(id,account_id,name,role,uidvalidity) VALUES ('drafts',?1,'Drafts','drafts',11)",
                [&account],
            )?;
            db.execute(
                "INSERT INTO folders(id,account_id,name,role,uidvalidity) VALUES ('other-inbox',?1,'INBOX','inbox',11)",
                [other],
            )?;
            db.execute(
                "INSERT INTO message_folders(message_id,folder_id,uid,uidvalidity)
                 VALUES (?1,'drafts',1,11),('remote-draft','drafts',2,11),('other-mail','other-inbox',1,11)",
                [&message],
            )?;
            Ok(())
        }).unwrap();
        let mut search = SearchEngine::open(&paths.search_index).unwrap();
        search.index_pending(&database, &blobs).unwrap();
        let request = SearchRequest {
            query: "报销".into(),
            limit: 1,
            ..Default::default()
        };
        assert_eq!(search.search(&database, &request).unwrap().total, 3);

        database.with_connection(|db| {
            db.execute(
                "INSERT INTO draft_mirrors(message_id,draft_id,account_id,folder_id,revision,retired)
                 VALUES (?1,'old-draft',?2,'drafts',1,1)",
                params![header, account],
            )?;
            db.execute(
                "INSERT INTO draft_cleanup(account_id,folder_id,uidvalidity,uid) VALUES (?1,'drafts',11,2)",
                [&account],
            )?;
            Ok(())
        }).unwrap();
        let page = search.search(&database, &request).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.hits[0].id, "other-mail");
        assert_eq!(
            search.matching_ids(&database, &request).unwrap(),
            ["other-mail"]
        );
        database
            .with_connection(|db| {
                db.execute(
                    "DELETE FROM message_folders WHERE message_id='remote-draft'",
                    [],
                )?;
                db.execute(
                    "DELETE FROM draft_cleanup WHERE folder_id='drafts' AND uid=2",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(search.search(&database, &request).unwrap().total, 1);
    }

    #[tokio::test]
    async fn chinese_english_filters_highlights_and_durable_updates() {
        let (_directory, paths, database, blobs, account, message) = fixture();
        let search = SearchHandle::start(paths.search_index, database.clone(), blobs).unwrap();
        search.wait_until_ready().await.unwrap();
        for query in [
            "发票",
            "发",
            "INVOICE",
            "subject:报销",
            "attachment:合同",
            "attachment:invoice",
            "from:alice",
        ] {
            let result = search
                .query(SearchRequest {
                    query: query.into(),
                    ..Default::default()
                })
                .await
                .unwrap();
            assert_eq!(result.total, 1, "query: {query}");
            assert_eq!(result.hits[0].id, message);
        }
        let result = search
            .query(SearchRequest {
                query: "发票".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(result.hits[0].snippet.contains("<b>"));
        assert!(!result.hits[0].snippet.contains("<img"));
        assert_eq!(
            search
                .query(SearchRequest {
                    account_id: Some("other".into()),
                    ..Default::default()
                })
                .await
                .unwrap()
                .total,
            0
        );
        assert_eq!(
            search
                .query(SearchRequest {
                    starred_only: true,
                    ..Default::default()
                })
                .await
                .unwrap()
                .total,
            0
        );
        database
            .with_connection(|connection| {
                connection.execute(
                    "UPDATE messages SET body_text='报销完成', is_starred=1, is_read=1 WHERE id=?1",
                    [&message],
                )?;
                Ok(())
            })
            .unwrap();
        search.wait_until_ready().await.unwrap();
        assert_eq!(
            search
                .query(SearchRequest {
                    query: "准备".into(),
                    ..Default::default()
                })
                .await
                .unwrap()
                .total,
            0
        );
        assert_eq!(
            search
                .query(SearchRequest {
                    query: "完成".into(),
                    starred_only: true,
                    ..Default::default()
                })
                .await
                .unwrap()
                .total,
            1
        );
        let mut unread = SearchRequest {
            query: "完成".into(),
            unread_only: true,
            ..Default::default()
        };
        assert_eq!(search.query(unread.clone()).await.unwrap().total, 0);
        unread.retained_read_ids.push(message.clone());
        assert_eq!(
            search.query(unread.clone()).await.unwrap().hits[0].id,
            message
        );
        unread.query = "准备".into();
        assert_eq!(search.query(unread).await.unwrap().total, 0);
        database
            .with_connection(|connection| {
                connection.execute("DELETE FROM accounts WHERE id=?1", [&account])?;
                Ok(())
            })
            .unwrap();
        search.wait_until_ready().await.unwrap();
        assert_eq!(
            search.query(SearchRequest::default()).await.unwrap().total,
            0
        );
        search.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn corruption_rebuilds_from_cached_gb18030_eml() {
        let (_directory, paths, database, blobs, account, message) = fixture();
        database
            .with_connection(|connection| {
                connection.execute(
                    "UPDATE messages SET subject='Encoded mail',body_text='' WHERE id=?1",
                    [&message],
                )?;
                Ok(())
            })
            .unwrap();
        let raw = b"Subject: Encoded mail\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=gb18030\r\n\r\n\xb7\xa2\xc6\xb1";
        let blob = blobs.store_eml(&account, &message, "2026-11", raw).unwrap();
        blobs.link_eml(&message, &blob).unwrap();
        drop(blob);
        let search =
            SearchHandle::start(paths.search_index.clone(), database.clone(), blobs.clone())
                .unwrap();
        search.wait_until_ready().await.unwrap();
        assert!(
            SearchHandle::start(paths.search_index.clone(), database.clone(), blobs.clone())
                .is_err()
        );
        search.shutdown().await.unwrap();
        fs::write(paths.search_index.join("meta.json"), b"{broken metadata").unwrap();
        let restored = SearchHandle::start(paths.search_index.clone(), database, blobs).unwrap();
        restored.wait_until_ready().await.unwrap();
        assert_eq!(
            restored
                .query(SearchRequest {
                    query: "body:发票".into(),
                    ..Default::default()
                })
                .await
                .unwrap()
                .total,
            1
        );
        restored.shutdown().await.unwrap();
    }

    #[test]
    fn lazy_jieba_and_idle_writer_release() {
        let (_directory, paths, database, blobs, _, _) = fixture();
        let mut engine = SearchEngine::open(&paths.search_index).unwrap();
        assert!(engine.writer.is_none());
        assert!(engine.jieba.get().is_none());

        database
            .with_connection(|connection| {
                connection.execute("DELETE FROM search_jobs", [])?;
                Ok(())
            })
            .unwrap();
        engine.index_pending(&database, &blobs).unwrap();
        assert!(engine.writer.is_none());
        assert!(engine.jieba.get().is_none());

        enqueue_all(&database).unwrap();
        engine.index_pending(&database, &blobs).unwrap();
        assert!(engine.writer.is_some());
        assert!(engine.jieba.get().is_some());

        engine.release_idle_writer(Duration::ZERO);
        assert!(engine.writer.is_none());
    }
}
