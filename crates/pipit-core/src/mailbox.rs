use crate::i18n;
use crate::{
    database::Database,
    recipient_evidence::{self, MatchedAlias},
    CoreError, Result,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailAddress {
    pub name: String,
    pub address: String,
}

pub fn parse_address(value: &str) -> Result<lettre::Address> {
    value.trim().parse().map_err(|_| {
        CoreError::InvalidInput(i18n::format!(
            "邮箱地址无效（{value}）",
            "Invalid email address ({value})"
        ))
    })
}

pub fn normalize_address(value: &str) -> Result<String> {
    parse_address(value)?;
    Ok(value.trim().to_lowercase())
}

#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub id: String,
    pub account_id: String,
    pub name: String,
    pub delimiter: Option<String>,
    pub role: Option<String>,
    pub unread_count: u64,
    pub selectable: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct MessageSummary {
    pub id: String,
    pub account_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder_id: Option<String>,
    pub subject: String,
    pub sender_name: String,
    pub sender_address: String,
    pub date: i64,
    pub preview: String,
    pub is_read: bool,
    pub is_starred: bool,
    pub has_attachments: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct MessageHeaders {
    #[serde(flatten)]
    pub summary: MessageSummary,
    pub to: Vec<MailAddress>,
    pub cc: Vec<MailAddress>,
    pub reply_to: Vec<MailAddress>,
    pub message_id_header: Option<String>,
    #[serde(flatten)]
    pub recipient_matches: RecipientMatches,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RecipientMatches {
    pub matched_aliases: Vec<MatchedAlias>,
    pub primary_recipient: bool,
}

#[derive(Debug, Copy, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailView {
    Inbox,
    Starred,
    Drafts,
    Sent,
    Folder,
}

#[derive(Debug, Copy, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailFilter {
    All,
    Unread,
    Starred,
}

#[derive(Debug, Deserialize)]
pub struct MailListScope {
    pub view: MailView,
    pub folder_id: Option<String>,
    pub filter: MailFilter,
    #[serde(default)]
    pub retained_read_ids: Vec<String>,
    pub group: Option<SenderSubject>,
}

#[derive(Debug, Deserialize)]
pub struct MailListRequest {
    #[serde(flatten)]
    pub scope: MailListScope,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct SenderSubject {
    pub sender_address: String,
    pub subject: String,
}

#[derive(Debug, Serialize)]
pub struct MessageGroup {
    #[serde(flatten)]
    pub key: SenderSubject,
    pub count: u64,
    pub unread: u64,
}

#[derive(Debug, Serialize)]
pub struct GroupedMessage {
    #[serde(flatten)]
    pub summary: MessageSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<MessageGroup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_key: Option<SenderSubject>,
}

#[derive(Debug, Serialize)]
pub struct MailListPage<T> {
    pub rows: Vec<T>,
    pub total: usize,
}

#[derive(Debug, Serialize)]
pub struct SelectableMessage {
    pub id: String,
    pub account_id: String,
    pub is_read: bool,
    pub is_starred: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_key: Option<SenderSubject>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct InboxCounts {
    pub all: u64,
    pub unread: u64,
    pub starred: u64,
}

#[derive(Debug, Serialize)]
pub struct FolderList {
    pub folders: Vec<Folder>,
    pub inbox_unread: u64,
    pub outbox_count: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct SidebarTotals {
    pub inbox: u64,
    pub account_inboxes: HashMap<String, u64>,
    pub folders: HashMap<String, u64>,
}

pub(crate) const SUMMARY: &str =
    "m.id,m.account_id,m.subject,m.sender_name,m.sender_address,m.date,
    m.preview,m.is_read,m.is_starred,m.has_attachments";
pub(crate) const VISIBLE: &str = "m.is_deleted=0 AND (m.move_to IS NOT NULL OR EXISTS (
    SELECT 1 FROM message_folders mf WHERE mf.message_id=m.id))";
pub(crate) const EFFECTIVE_FOLDER: &str =
    "(m.move_to=f.id OR EXISTS (SELECT 1 FROM message_folders mf
    WHERE mf.message_id=m.id AND mf.folder_id=f.id AND mf.folder_id IS NOT m.move_from))";
pub(crate) const NOT_MIRRORED_DRAFT: &str = "
    NOT EXISTS (
        SELECT 1 FROM draft_mirrors dm
        WHERE dm.account_id=m.account_id AND dm.message_id=lower(trim(m.message_id_header,'<> '))
    )
    AND NOT EXISTS (
        SELECT 1 FROM drafts d
        WHERE d.account_id=m.account_id AND d.remote_cache_id=m.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM drafts d WHERE d.account_id=m.account_id AND (
            d.conflict_message_id=m.id
            OR (m.provider_message_id IS NOT NULL AND d.remote_provider_id=m.provider_message_id)
        )
    )
    AND NOT EXISTS (
        SELECT 1 FROM drafts d
        WHERE d.account_id=m.account_id AND d.id=substr(m.message_id_header,1,36)
            AND (m.message_id_header=d.id || '@draft.pipit.local'
                 OR m.message_id_header GLOB d.id || '-[0-9]*@draft.pipit.local')
    )
    AND NOT EXISTS (
        SELECT 1 FROM message_folders mf JOIN drafts d
            ON d.account_id=m.account_id AND d.remote_folder_id=mf.folder_id
            AND d.remote_uidvalidity=mf.uidvalidity AND d.remote_uid=mf.uid
        WHERE mf.message_id=m.id
    )
    AND NOT EXISTS (
        SELECT 1 FROM message_folders mf JOIN draft_cleanup dc
            ON dc.account_id=m.account_id AND dc.folder_id=mf.folder_id
            AND dc.uidvalidity=mf.uidvalidity AND dc.uid=mf.uid
        WHERE mf.message_id=m.id
    )";

const DIALOGUE_PREFIX: &str = "dialogue:";

struct GroupCandidate {
    summary: MessageSummary,
    to_json: String,
    cc_json: String,
    account_email: String,
}

fn normalize_email(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

fn strip_reply_prefixes(subject: &str) -> (String, bool) {
    let mut current = subject.trim();
    let mut stripped = false;
    while let Some(rest) = strip_single_reply_prefix(current) {
        current = rest.trim_start();
        stripped = true;
    }
    (current.trim().to_owned(), stripped)
}

fn strip_single_reply_prefix(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    // Handle urgent tag placed right before a reply prefix, e.g. "急 Re: ..."
    if let Some(after_urgent) = trimmed.strip_prefix("急") {
        let rest = after_urgent.trim_start();
        if let Some(after_reply) = strip_plain_reply_token(rest) {
            return Some(after_reply);
        }
    }
    strip_plain_reply_token(trimmed)
}

fn strip_plain_reply_token(input: &str) -> Option<&str> {
    for prefix in ["回复", "答复"] {
        if let Some(rest) = input.strip_prefix(prefix) {
            let rest = rest.trim_start();
            if let Some(after) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('：')) {
                return Some(after);
            }
        }
    }
    let bytes = input.as_bytes();
    for ascii in ["re", "aw", "sv"] {
        if bytes.len() > ascii.len() && input.is_char_boundary(ascii.len()) {
            let (head, tail) = input.split_at(ascii.len());
            if head.eq_ignore_ascii_case(ascii) {
                let tail = tail.trim_start();
                if let Some(after) = tail.strip_prefix(':').or_else(|| tail.strip_prefix('：')) {
                    return Some(after);
                }
            }
        }
    }
    None
}

fn two_party_pair(
    sender: &str,
    to_json: &str,
    cc_json: &str,
    account_email: &str,
) -> Option<(String, String)> {
    let sender = normalize_email(sender);
    if sender.is_empty() {
        return None;
    }
    let mut participants = BTreeSet::new();
    participants.insert(sender);
    let mut had_recipient = false;
    for address in decode_addresses(to_json)
        .into_iter()
        .chain(decode_addresses(cc_json))
    {
        let normalized = normalize_email(&address.address);
        if !normalized.is_empty() {
            had_recipient = true;
            participants.insert(normalized);
        }
    }
    if !had_recipient {
        let acct = normalize_email(account_email);
        if !acct.is_empty() {
            participants.insert(acct);
        }
    }
    if participants.len() != 2 {
        return None;
    }
    let mut iter = participants.into_iter();
    Some((iter.next()?, iter.next()?))
}

fn dialogue_key(pair: &(String, String), base_subject: &str) -> SenderSubject {
    SenderSubject {
        sender_address: format!("{DIALOGUE_PREFIX}{}|{}", pair.0, pair.1),
        subject: base_subject.to_owned(),
    }
}

fn sender_subject_key_for(sender: &str, subject: &str) -> Option<SenderSubject> {
    let sender_address = normalize_email(sender);
    let subject = subject.trim().to_owned();
    if sender_address.is_empty() || subject.is_empty() {
        return None;
    }
    Some(SenderSubject {
        sender_address,
        subject,
    })
}

fn assign_group_keys(candidates: &[GroupCandidate]) -> Vec<Option<SenderSubject>> {
    // Pass 1: identify ongoing two-party reply dialogues.
    // A (two-party participant pair, stripped base subject) qualifies as a two-party dialogue when
    // there are at least 2 messages sharing that pair + base subject, at least one has a reply
    // prefix (Re:/回复:/答复:), AND either:
    //   - both parties have sent messages in the thread (back-and-forth conversation), OR
    //   - there are at least 2 reply messages in the thread (continuous replies such as
    //     "Re: X" and "Re: Re: X").
    //
    // Pass 1b: also detect same-sender continuous reply threads (at least 2 reply messages with
    // the same sender and stripped base subject, e.g. "Re: X", "Re: Re: X", even when CC lists
    // have >2 participants).
    #[derive(Default)]
    struct PairStats {
        count: usize,
        reply_count: usize,
        senders: BTreeSet<String>,
    }

    let mut pair_stats: HashMap<((String, String), String), PairStats> = HashMap::new();
    let mut sender_reply_counts: HashMap<(String, String), usize> = HashMap::new();

    let mut parsed = Vec::with_capacity(candidates.len());

    for candidate in candidates {
        let sender = normalize_email(&candidate.summary.sender_address);
        let raw_subject = candidate.summary.subject.trim().to_owned();
        let (base_subject, is_reply) = strip_reply_prefixes(&raw_subject);
        let pair = two_party_pair(
            &sender,
            &candidate.to_json,
            &candidate.cc_json,
            &candidate.account_email,
        );

        if !base_subject.is_empty() {
            if let Some(pair) = pair.as_ref() {
                let entry = pair_stats
                    .entry((pair.clone(), base_subject.clone()))
                    .or_default();
                entry.count += 1;
                if is_reply {
                    entry.reply_count += 1;
                }
                if !sender.is_empty() {
                    entry.senders.insert(sender.clone());
                }
            }
            if !sender.is_empty() && is_reply {
                *sender_reply_counts
                    .entry((sender.clone(), base_subject.clone()))
                    .or_insert(0) += 1;
            }
        }

        parsed.push((sender, raw_subject, base_subject, pair));
    }

    parsed
        .into_iter()
        .map(|(sender, raw_subject, base_subject, pair)| {
            if !base_subject.is_empty() {
                if let Some(pair) = pair {
                    if let Some(stats) = pair_stats.get(&(pair.clone(), base_subject.clone())) {
                        let is_two_way_dialogue =
                            stats.count >= 2 && stats.reply_count >= 1 && stats.senders.len() >= 2;
                        let is_continuous_replies = stats.reply_count >= 2;
                        if is_two_way_dialogue || is_continuous_replies {
                            return Some(dialogue_key(&pair, &base_subject));
                        }
                    }
                }
                if !sender.is_empty()
                    && sender_reply_counts
                        .get(&(sender.clone(), base_subject.clone()))
                        .copied()
                        .unwrap_or(0)
                        >= 2
                {
                    return Some(SenderSubject {
                        sender_address: sender,
                        subject: base_subject,
                    });
                }
            }
            sender_subject_key_for(&sender, &raw_subject)
        })
        .collect()
}

fn list_scope() -> String {
    format!(
        "{VISIBLE}
        AND {NOT_MIRRORED_DRAFT}
        AND ((?1 IS NULL AND ?2 IS NULL) OR EXISTS (
            SELECT 1 FROM folders f WHERE f.account_id=m.account_id
            AND ((?1 IS NOT NULL AND f.role=?1) OR (?2 IS NOT NULL AND f.id=?2))
            AND {EFFECTIVE_FOLDER}))"
    )
}

pub fn folders(database: &Database) -> Result<FolderList> {
    database.with_connection(|db| {
        let mut statement = db.prepare("SELECT id,account_id,COALESCE(NULLIF(display_name,''),name),
            delimiter,role,unread_count,selectable FROM folders ORDER BY role IS NOT 'inbox',name COLLATE NOCASE")?;
        let rows = statement.query_map([], |row| Ok(Folder {
            id: row.get(0)?, account_id: row.get(1)?, name: row.get(2)?, delimiter: row.get(3)?,
            role: row.get(4)?, unread_count: row.get(5)?, selectable: row.get(6)?,
        }))?;
        Ok(FolderList {
            folders: rows.collect::<rusqlite::Result<_>>()?,
            inbox_unread: inbox_unread(db)?,
            outbox_count: db.query_row("SELECT count(*) FROM outbox", [], |row| row.get(0))?,
        })
    })
}

pub fn sidebar_totals(database: &Database) -> Result<SidebarTotals> {
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "WITH visible AS (
                SELECT m.id, m.account_id, m.move_from, m.move_to
                FROM messages m WHERE m.is_deleted=0 AND {NOT_MIRRORED_DRAFT}
            ), placements AS (
                SELECT mf.folder_id, m.id AS message_id, m.account_id
                FROM message_folders mf JOIN visible m ON m.id=mf.message_id
                WHERE mf.folder_id IS NOT m.move_from
                UNION
                SELECT move_to, id, account_id FROM visible WHERE move_to IS NOT NULL
            )
            SELECT f.id, f.account_id, count(p.message_id)
            FROM folders f
            LEFT JOIN placements p ON p.folder_id=f.id AND p.account_id=f.account_id
            GROUP BY f.id
            UNION ALL
            SELECT NULL, f.account_id, count(DISTINCT p.message_id)
            FROM folders f JOIN placements p ON p.folder_id=f.id AND p.account_id=f.account_id
            WHERE f.role='inbox' GROUP BY f.account_id"
        ))?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get(1)?,
                row.get::<_, u64>(2)?,
            ))
        })?;
        let mut totals = SidebarTotals::default();
        for row in rows {
            let (folder_id, account_id, count) = row?;
            if let Some(folder_id) = folder_id {
                totals.folders.insert(folder_id, count);
            } else {
                totals.inbox += count;
                totals.account_inboxes.insert(account_id, count);
            }
        }
        for mailbox in crate::compose::drafts_view::draft_mailboxes_in(db, true)? {
            if let Some(folder_id) = mailbox.folder_id {
                totals.folders.insert(folder_id, mailbox.total);
            }
        }
        Ok(totals)
    })
}

fn load_scope_candidates(
    database: &Database,
    scope: &MailListScope,
) -> Result<Vec<GroupCandidate>> {
    let filter = base_list_filter();
    read_mail_list_base(
        database,
        scope,
        None,
        &format!(
            "SELECT {SUMMARY},m.to_json,m.cc_json,COALESCE((SELECT email FROM accounts a WHERE a.id=m.account_id),'') FROM messages m WHERE {filter}
             ORDER BY m.date DESC,m.id LIMIT ?5 OFFSET ?6"
        ),
        |row| {
            Ok(GroupCandidate {
                summary: summary_row(row)?,
                to_json: row.get(10)?,
                cc_json: row.get(11)?,
                account_email: row.get(12)?,
            })
        },
    )
}

fn load_related_sent_for_dialogue(
    database: &Database,
    scope: &MailListScope,
    inbox_candidates: &[GroupCandidate],
) -> Result<Vec<GroupCandidate>> {
    if !matches!(scope.view, MailView::Inbox | MailView::Folder) {
        return Ok(Vec::new());
    }
    if matches!(scope.filter, MailFilter::Unread | MailFilter::Starred) {
        return Ok(Vec::new());
    }
    let account_filter = if matches!(scope.view, MailView::Folder) {
        let Some(folder_id) = scope.folder_id.as_deref() else {
            return Ok(Vec::new());
        };
        let is_inbox_folder: Option<String> = database.with_connection(|db| {
            Ok(db
                .query_row(
                    "SELECT account_id FROM folders WHERE id=?1 AND role='inbox'",
                    [folder_id],
                    |row| row.get(0),
                )
                .optional()?)
        })?;
        let Some(account_id) = is_inbox_folder else {
            return Ok(Vec::new());
        };
        Some(account_id)
    } else {
        None
    };

    // Collect normalized (pair, base_subject) and (sender, base_subject) from inbox candidates
    // so we only pull in Sent replies that actually belong to an existing two-party thread in view.
    let mut inbox_ids = HashSet::with_capacity(inbox_candidates.len());
    let mut inbox_pairs: HashSet<((String, String), String)> =
        HashSet::with_capacity(inbox_candidates.len());
    for candidate in inbox_candidates {
        inbox_ids.insert(candidate.summary.id.clone());
        let (base_subject, _) = strip_reply_prefixes(&candidate.summary.subject);
        if base_subject.is_empty() {
            continue;
        }
        if let Some(pair) = two_party_pair(
            &candidate.summary.sender_address,
            &candidate.to_json,
            &candidate.cc_json,
            &candidate.account_email,
        ) {
            inbox_pairs.insert((pair, base_subject));
        }
    }
    if inbox_pairs.is_empty() {
        return Ok(Vec::new());
    }

    let sent_sql = format!(
        "SELECT {SUMMARY},m.to_json,m.cc_json,COALESCE((SELECT email FROM accounts a WHERE a.id=m.account_id),'')
         FROM messages m
         WHERE {VISIBLE} AND {NOT_MIRRORED_DRAFT}
           AND (?1 IS NULL OR m.account_id=?1)
           AND EXISTS (
               SELECT 1 FROM folders f WHERE f.account_id=m.account_id AND f.role='sent' AND {EFFECTIVE_FOLDER}
           )
         ORDER BY m.date DESC,m.id"
    );
    let sent_rows = database.with_connection(|db| {
        let mut statement = db.prepare_cached(&sent_sql)?;
        let rows = statement.query_map([account_filter.as_deref()], |row| {
            Ok(GroupCandidate {
                summary: summary_row(row)?,
                to_json: row.get(10)?,
                cc_json: row.get(11)?,
                account_email: row.get(12)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })?;

    Ok(sent_rows
        .into_iter()
        .filter(|candidate| {
            if inbox_ids.contains(&candidate.summary.id) {
                return false;
            }
            let (base_subject, _) = strip_reply_prefixes(&candidate.summary.subject);
            if base_subject.is_empty() {
                return false;
            }
            two_party_pair(
                &candidate.summary.sender_address,
                &candidate.to_json,
                &candidate.cc_json,
                &candidate.account_email,
            )
            .is_some_and(|pair| inbox_pairs.contains(&(pair, base_subject)))
        })
        .collect())
}

struct GroupedCandidates {
    candidates: Vec<GroupCandidate>,
    keys: Vec<Option<SenderSubject>>,
    scope_ids: HashSet<String>,
}

fn load_grouped_candidates(
    database: &Database,
    scope: &MailListScope,
) -> Result<GroupedCandidates> {
    let mut candidates = load_scope_candidates(database, scope)?;
    let scope_ids: HashSet<String> = candidates
        .iter()
        .map(|candidate| candidate.summary.id.clone())
        .collect();
    let related_sent = load_related_sent_for_dialogue(database, scope, &candidates)?;
    if !related_sent.is_empty() {
        // Keep only sent items that actually form a qualifying two-party reply dialogue
        // (i.e. at least one reply message in the pair+base_subject thread).
        candidates.extend(related_sent);
        candidates.sort_by(|a, b| {
            b.summary
                .date
                .cmp(&a.summary.date)
                .then_with(|| a.summary.id.cmp(&b.summary.id))
        });
        let keys = assign_group_keys(&candidates);
        let mut filtered_candidates = Vec::with_capacity(candidates.len());
        let mut filtered_keys = Vec::with_capacity(keys.len());
        for (candidate, key) in candidates.into_iter().zip(keys) {
            let in_scope = scope_ids.contains(&candidate.summary.id);
            let is_dialogue = key
                .as_ref()
                .is_some_and(|k| k.sender_address.starts_with(DIALOGUE_PREFIX));
            if in_scope || is_dialogue {
                filtered_candidates.push(candidate);
                filtered_keys.push(key);
            }
        }
        Ok(GroupedCandidates {
            candidates: filtered_candidates,
            keys: filtered_keys,
            scope_ids,
        })
    } else {
        let keys = assign_group_keys(&candidates);
        Ok(GroupedCandidates {
            candidates,
            keys,
            scope_ids,
        })
    }
}

pub fn messages(database: &Database, request: &MailListRequest) -> Result<Vec<MessageSummary>> {
    Ok(messages_page(database, request)?.rows)
}

pub fn messages_page(
    database: &Database,
    request: &MailListRequest,
) -> Result<MailListPage<MessageSummary>> {
    if let Some(target_group) = request.scope.group.as_ref() {
        let GroupedCandidates {
            candidates, keys, ..
        } = load_grouped_candidates(database, &request.scope)?;
        let limit = request.limit.clamp(1, 250);
        let matching: Vec<MessageSummary> = candidates
            .into_iter()
            .zip(keys)
            .filter_map(|(candidate, key)| {
                (key.as_ref() == Some(target_group)).then_some(candidate.summary)
            })
            .collect();
        let total = matching.len();
        let rows = matching
            .into_iter()
            .skip(request.offset)
            .take(limit)
            .collect();
        return Ok(MailListPage { rows, total });
    }
    let filter = base_list_filter();
    read_mail_list_page(
        database,
        &request.scope,
        request.offset,
        request.limit,
        &format!(
            "SELECT {SUMMARY} FROM messages m WHERE {filter}
             ORDER BY m.date DESC,m.id LIMIT ?5 OFFSET ?6"
        ),
        &format!("SELECT count(*) FROM messages m WHERE {filter}"),
        summary_row,
    )
}

pub fn message_groups(
    database: &Database,
    request: &MailListRequest,
) -> Result<Vec<GroupedMessage>> {
    Ok(message_groups_page(database, request)?.rows)
}

pub fn message_groups_page(
    database: &Database,
    request: &MailListRequest,
) -> Result<MailListPage<GroupedMessage>> {
    let GroupedCandidates {
        candidates, keys, ..
    } = load_grouped_candidates(database, &request.scope)?;
    let mut totals: HashMap<SenderSubject, (u64, u64)> = HashMap::new();
    for (candidate, key) in candidates.iter().zip(keys.iter()) {
        if let Some(key) = key {
            let entry = totals.entry(key.clone()).or_insert((0, 0));
            entry.0 += 1;
            if !candidate.summary.is_read {
                entry.1 += 1;
            }
        }
    }

    let limit = request.limit.clamp(1, 250);
    let mut seen: HashSet<SenderSubject> = HashSet::with_capacity(totals.len());
    let mut grouped = Vec::new();
    for (candidate, key) in candidates.into_iter().zip(keys) {
        if let Some(target) = request.scope.group.as_ref() {
            if key.as_ref() != Some(target) {
                continue;
            }
        }
        match key {
            Some(key) => {
                if !seen.insert(key.clone()) {
                    continue;
                }
                let (count, unread) = totals.get(&key).copied().unwrap_or((1, 0));
                let (group, group_key) = if count > 1 {
                    (Some(MessageGroup { key, count, unread }), None)
                } else {
                    (None, Some(key))
                };
                grouped.push(GroupedMessage {
                    summary: candidate.summary,
                    group,
                    group_key,
                });
            }
            None => {
                grouped.push(GroupedMessage {
                    summary: candidate.summary,
                    group: None,
                    group_key: None,
                });
            }
        }
    }
    let total = grouped.len();
    let rows = grouped
        .into_iter()
        .skip(request.offset)
        .take(limit)
        .collect();
    Ok(MailListPage { rows, total })
}

pub fn selectable_messages(
    database: &Database,
    scope: &MailListScope,
) -> Result<Vec<SelectableMessage>> {
    let GroupedCandidates {
        candidates,
        keys,
        scope_ids,
    } = load_grouped_candidates(database, scope)?;
    Ok(candidates
        .into_iter()
        .zip(keys)
        .filter_map(|(candidate, key)| {
            if let Some(target) = scope.group.as_ref() {
                if key.as_ref() != Some(target) {
                    return None;
                }
            } else if !scope_ids.contains(&candidate.summary.id) {
                return None;
            }
            Some(SelectableMessage {
                id: candidate.summary.id,
                account_id: candidate.summary.account_id,
                is_read: candidate.summary.is_read,
                is_starred: candidate.summary.is_starred,
                group_key: key,
            })
        })
        .collect())
}

pub fn selectable_search_messages(
    database: &Database,
    ids: &[String],
) -> Result<Vec<SelectableMessage>> {
    let ids = serde_json::json!(ids).to_string();
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "SELECT m.id,m.account_id,m.is_read,m.is_starred
             FROM messages m WHERE m.id IN (SELECT value FROM json_each(?1))
             AND {VISIBLE} AND {NOT_MIRRORED_DRAFT}"
        ))?;
        let rows = statement.query_map([ids], |row| {
            Ok(SelectableMessage {
                id: row.get(0)?,
                account_id: row.get(1)?,
                is_read: row.get(2)?,
                is_starred: row.get(3)?,
                group_key: None,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

fn base_list_filter() -> String {
    format!(
        "{} AND (NOT ?3 OR m.is_read=0 OR m.id IN (SELECT value FROM json_each(?7)))
            AND (NOT ?4 OR m.is_starred=1)",
        list_scope()
    )
}

struct ListScopeParams<'a> {
    scope: Option<&'static str>,
    folder_id: Option<&'a str>,
    unread: bool,
    starred: bool,
    retained_read_ids: Option<String>,
}

fn resolve_list_scope_params(request: &MailListScope) -> Result<ListScopeParams<'_>> {
    let scope = match request.view {
        MailView::Inbox => Some("inbox"),
        MailView::Sent => Some("sent"),
        MailView::Drafts => Some("drafts"),
        MailView::Starred | MailView::Folder => None,
    };
    if matches!(request.view, MailView::Folder) && request.folder_id.is_none() {
        return Err(CoreError::InvalidInput(
            i18n::pick("请选择邮件文件夹", "Choose a mail folder").into(),
        ));
    }
    let folder_id = request
        .folder_id
        .as_deref()
        .filter(|_| matches!(request.view, MailView::Folder));
    let unread = matches!(request.filter, MailFilter::Unread);
    let retained_read_ids = (unread && !request.retained_read_ids.is_empty())
        .then(|| serde_json::json!(request.retained_read_ids).to_string());
    let starred =
        matches!(request.filter, MailFilter::Starred) || matches!(request.view, MailView::Starred);
    Ok(ListScopeParams {
        scope,
        folder_id,
        unread,
        starred,
        retained_read_ids,
    })
}

fn read_mail_list_base<T>(
    database: &Database,
    request: &MailListScope,
    page: Option<(usize, usize)>,
    sql: &str,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>> {
    let resolved = resolve_list_scope_params(request)?;
    let (limit, offset) = page.map_or((-1, 0), |(offset, limit)| {
        (limit.clamp(1, 250) as i64, offset)
    });
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(sql)?;
        let rows = statement.query_map(
            params![
                resolved.scope,
                resolved.folder_id,
                resolved.unread,
                resolved.starred,
                limit,
                offset,
                resolved.retained_read_ids,
            ],
            map,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

fn read_mail_list_page<T>(
    database: &Database,
    request: &MailListScope,
    offset: usize,
    limit: usize,
    rows_sql: &str,
    count_sql: &str,
    map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> Result<MailListPage<T>> {
    let resolved = resolve_list_scope_params(request)?;
    let clamped_limit = limit.clamp(1, 250);
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(rows_sql)?;
        let rows = statement
            .query_map(
                params![
                    resolved.scope,
                    resolved.folder_id,
                    resolved.unread,
                    resolved.starred,
                    clamped_limit as i64,
                    offset,
                    resolved.retained_read_ids,
                ],
                map,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let total = if offset == 0 && rows.len() < clamped_limit {
            rows.len()
        } else {
            let mut count_statement = db.prepare_cached(count_sql)?;
            count_statement.query_row(
                params![
                    resolved.scope,
                    resolved.folder_id,
                    resolved.unread,
                    resolved.starred,
                    clamped_limit as i64,
                    offset,
                    resolved.retained_read_ids,
                ],
                |row| row.get::<_, usize>(0),
            )?
        };
        Ok(MailListPage { rows, total })
    })
}

pub fn inbox_counts(database: &Database, folder_id: Option<&str>) -> Result<InboxCounts> {
    let role = folder_id.is_none().then_some("inbox");
    let scope = list_scope();
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "SELECT count(*), count(*) FILTER (WHERE m.is_read=0), count(*) FILTER (WHERE m.is_starred=1)
            FROM messages m WHERE {scope}"
        ))?;
        Ok(statement.query_row(params![role, folder_id], |row| {
            Ok(InboxCounts {
                all: row.get(0)?,
                unread: row.get(1)?,
                starred: row.get(2)?,
            })
        })?)
    })
}

pub fn summaries(database: &Database, ids: &[String]) -> Result<Vec<MessageSummary>> {
    let limited: Vec<&String> = ids.iter().take(250).collect();
    if limited.is_empty() {
        return Ok(Vec::new());
    }
    let ids_json = serde_json::json!(&limited).to_string();
    let by_id = database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "SELECT {SUMMARY} FROM messages m
             WHERE m.id IN (SELECT value FROM json_each(?1))
             AND {VISIBLE} AND {NOT_MIRRORED_DRAFT}"
        ))?;
        let rows = statement.query_map([ids_json], summary_row)?;
        let mut map = HashMap::with_capacity(limited.len());
        for row in rows {
            let summary = row?;
            map.insert(summary.id.clone(), summary);
        }
        Ok(map)
    })?;
    Ok(limited
        .into_iter()
        .filter_map(|id| by_id.get(id).cloned())
        .collect())
}

pub fn headers(database: &Database, id: &str) -> Result<MessageHeaders> {
    database.with_connection(|db| {
        let row = db.query_row(
            &format!("SELECT {SUMMARY}, m.to_json,m.cc_json,m.reply_to_json,m.message_id_header FROM messages m WHERE m.id=?1"),
            [id],
            |row| Ok(MessageHeaders {
                summary: summary_row(row)?,
                to: decode_addresses(row.get::<_, String>(10)?.as_str()),
                cc: decode_addresses(row.get::<_, String>(11)?.as_str()),
                reply_to: decode_addresses(row.get::<_, String>(12)?.as_str()),
                message_id_header: row.get(13)?,
                recipient_matches: RecipientMatches::default(),
            }),
        ).optional()?;
        let mut headers = row.ok_or_else(|| CoreError::NotFound(i18n::pick("邮件已不存在", "Message no longer exists").into()))?;
        headers.recipient_matches = match_recipients(db, id, &headers.summary.account_id)?;
        Ok(headers)
    })
}

pub fn recipient_matches(database: &Database, id: &str) -> Result<RecipientMatches> {
    database.with_connection(|db| {
        let account_id: String = db
            .query_row("SELECT account_id FROM messages WHERE id=?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .ok_or_else(|| {
                CoreError::NotFound(i18n::pick("邮件已不存在", "Message no longer exists").into())
            })?;
        match_recipients(db, id, &account_id)
    })
}

fn match_recipients(db: &Connection, id: &str, account_id: &str) -> Result<RecipientMatches> {
    let (matched_aliases, primary_recipient) = recipient_evidence::matches(db, id, account_id)?;
    Ok(RecipientMatches {
        matched_aliases,
        primary_recipient,
    })
}

pub(crate) fn decode_addresses(json: &str) -> Vec<MailAddress> {
    serde_json::from_str(json).unwrap_or_default()
}

pub(crate) fn inbox_unread(db: &Connection) -> Result<u64> {
    Ok(db.query_row(
        "SELECT COALESCE(sum(unread_count),0) FROM folders WHERE role='inbox'",
        [],
        |row| row.get(0),
    )?)
}

pub(crate) fn update_unread(db: &Connection, account_id: &str) -> Result<()> {
    db.execute(
        &format!(
            "WITH unread(folder_id,message_id) AS (
                SELECT mf.folder_id,m.id FROM message_folders mf JOIN messages m ON m.id=mf.message_id
                WHERE m.account_id=?1 AND m.is_read=0 AND m.is_deleted=0 AND mf.folder_id IS NOT m.move_from
                    AND {NOT_MIRRORED_DRAFT}
                UNION SELECT m.move_to,m.id FROM messages m
                WHERE m.account_id=?1 AND m.is_read=0 AND m.is_deleted=0 AND m.move_to IS NOT NULL
                    AND {NOT_MIRRORED_DRAFT}
            ), counts AS (SELECT folder_id,count(*) AS total FROM unread GROUP BY folder_id)
            UPDATE folders SET unread_count=COALESCE((SELECT total FROM counts WHERE folder_id=folders.id),0)
            WHERE account_id=?1"
        ),
        [account_id],
    )?;
    Ok(())
}

pub(crate) fn summary_row(row: &Row<'_>) -> rusqlite::Result<MessageSummary> {
    Ok(MessageSummary {
        id: row.get(0)?,
        account_id: row.get(1)?,
        folder_id: None,
        subject: row.get(2)?,
        sender_name: row.get(3)?,
        sender_address: row.get(4)?,
        date: row.get(5)?,
        preview: row.get(6)?,
        is_read: row.get(7)?,
        is_starred: row.get(8)?,
        has_attachments: row.get(9)?,
    })
}
