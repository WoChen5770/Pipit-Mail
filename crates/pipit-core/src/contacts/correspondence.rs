use crate::i18n;
use crate::{
    database::Database,
    mailbox::{
        summary_row, MailListPage, MessageSummary, SelectableMessage, EFFECTIVE_FOLDER,
        NOT_MIRRORED_DRAFT, SUMMARY,
    },
    CoreError, Result,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use super::{read_contact, search_term, Contact, ContactSource, CONTACT_SEARCH};

mod evidence;
mod flags;
pub(crate) use evidence::{
    backfill, incoming, record, record_with_contact_star, remember_delivery, schedule_backfill,
};
pub use flags::{mark_received_read, set_starred};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Received,
    Sent,
}

impl Direction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Sent => "sent",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailScope {
    pub contact_id: String,
    pub direction: Direction,
    #[serde(default)]
    pub unread_only: bool,
    #[serde(default)]
    pub retained_read_ids: Vec<String>,
}

const READ_FILTER: &str =
    "(?3 IS NULL OR c.is_read=0 OR c.message_id IN (SELECT value FROM json_each(?3)))";

impl MailScope {
    fn retained_reads(&self) -> Option<String> {
        self.unread_only
            .then(|| serde_json::json!(self.retained_read_ids).to_string())
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    Added,
    Name,
    Received,
    Unread,
    Sent,
    #[default]
    Recent,
    Count,
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    Asc,
    #[default]
    Desc,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
pub struct DirectoryQuery {
    pub query: String,
    pub source: ContactSource,
    pub sort: SortField,
    pub order: SortOrder,
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct DirectoryContact {
    #[serde(flatten)]
    pub contact: Contact,
    pub created_at: i64,
    pub received_count: u64,
    pub sent_count: u64,
    pub unread_count: u64,
    pub last_correspondence_at: Option<i64>,
    pub is_starred: bool,
}

#[derive(Debug, Serialize)]
pub struct DirectoryPage {
    pub contacts: Vec<DirectoryContact>,
    pub total: usize,
    pub preparing: bool,
}

#[derive(Debug, Serialize)]
pub struct ContactHistory {
    pub contact: DirectoryContact,
    pub preparing: bool,
}

// All Mail supplies a location when a provider keeps only the aggregate copy.
// A draft, junk, or trash role takes precedence over that aggregate membership.
const EXCLUDED_ROLES: &str = "('drafts','junk','trash')";
const AGGREGATE_ROLES: &str = "('all','starred')";
const NO_DRAFT_FLAG: &str = r"NOT EXISTS (
    SELECT 1 FROM message_folders mf JOIN json_each(mf.flags_json) flag
    WHERE mf.message_id=m.id AND mf.folder_id IS NOT m.move_from AND lower(flag.value)='\draft')";
const EFFECTIVE_MEMBERSHIPS: &str = r"
    SELECT m.move_to WHERE m.move_to IS NOT NULL
    UNION ALL
    SELECT mf.folder_id FROM message_folders mf
    WHERE mf.message_id=m.id AND mf.folder_id IS NOT m.move_from
      AND mf.folder_id IS NOT m.move_to
      AND NOT EXISTS (SELECT 1 FROM json_each(mf.flags_json) flag WHERE lower(flag.value)='\deleted')";

fn visible_folder() -> String {
    format!(
        "SELECT id FROM (
             SELECT f.id,COALESCE(f.role,'') IN {AGGREGATE_ROLES} AS aggregate,
                    f.id IS NOT m.move_to AS not_destination,f.role IS NOT 'all' AS not_all_mail
             FROM folders f WHERE f.id IN ({EFFECTIVE_MEMBERSHIPS}) AND f.account_id=m.account_id
               AND f.selectable=1 AND COALESCE(f.role,'') NOT IN {EXCLUDED_ROLES}
               AND (COALESCE(f.role,'') NOT IN {AGGREGATE_ROLES} OR NOT EXISTS (
                   SELECT 1 FROM folders f WHERE f.account_id=m.account_id
                     AND f.role IN {EXCLUDED_ROLES} AND {EFFECTIVE_FOLDER}))
         ) ORDER BY aggregate,not_destination,not_all_mail,id LIMIT 1"
    )
}

pub(crate) fn effective_folder(db: &Connection, id: &str) -> Result<Option<String>> {
    let folder = visible_folder();
    Ok(db
        .prepare_cached(&format!(
            "SELECT ({folder}) FROM messages m WHERE m.id=?1 AND m.is_deleted=0
         AND {NOT_MIRRORED_DRAFT} AND {NO_DRAFT_FLAG}"
        ))?
        .query_row([id], |row| row.get(0))
        .optional()?
        .flatten())
}

const LOCAL_ADDRESSES: &str = "SELECT contact_address_key(email) AS address_key FROM accounts
     UNION SELECT address_key FROM account_aliases";

// An address is a candidate when any cached name matches. The search predicate
// runs again after choosing the current eligible name.
pub(super) const SEARCH_MAIL_SENDERS: &str = "AND d.sender_key IN (
    SELECT candidate.sender_key FROM message_correspondence candidate
    JOIN messages envelope ON envelope.id=candidate.message_id
    WHERE candidate.direction='received' AND (instr(candidate.sender_key,?1)>0 OR
        instr(contact_name_key(contact_sender_name(envelope.sender_name)),?1)>0))";

pub(super) fn is_local_address(db: &Connection, key: &str) -> Result<bool> {
    Ok(db
        .prepare_cached(&format!(
            "SELECT EXISTS(SELECT 1 FROM ({LOCAL_ADDRESSES}) WHERE address_key=?1)"
        ))?
        .query_row([key], |row| row.get(0))?)
}

pub(super) fn recognized_ctes(sender_filter: &str) -> String {
    let folder = visible_folder();
    format!(
        "local_addresses AS MATERIALIZED ({LOCAL_ADDRESSES}),
         eligible_incoming AS MATERIALIZED (
            SELECT d.sender_key AS email_key,m.sender_address AS email,
                   contact_sender_name(m.sender_name) AS display_name,m.date,m.id
            FROM message_correspondence d JOIN messages m ON m.id=d.message_id
            WHERE d.direction='received' {sender_filter}
              AND m.is_deleted=0 AND {NOT_MIRRORED_DRAFT} AND {NO_DRAFT_FLAG}
              AND NOT EXISTS (SELECT 1 FROM local_addresses WHERE address_key=d.sender_key)
              AND NOT EXISTS (SELECT 1 FROM contacts WHERE email_key=d.sender_key)
              AND NOT EXISTS (SELECT 1 FROM contact_removals WHERE email_key=d.sender_key)
              AND ({folder}) IS NOT NULL
         ), incoming_names AS (
            SELECT *, ROW_NUMBER() OVER (
                PARTITION BY email_key ORDER BY display_name='',date DESC,id
            ) AS name_rank, MIN(date) OVER (PARTITION BY email_key) AS created_at
            FROM eligible_incoming
         ), recognized AS (
            SELECT email_key,email,display_name,contact_name_key(display_name) AS name_key,created_at
            FROM incoming_names WHERE name_rank=1
         )"
    )
}

// A search combines sources. A browse can skip the other source entirely.
fn scoped_contacts(source: Option<ContactSource>, single: bool) -> String {
    let filter = if single {
        "email_key=contact_address_key(?1)"
    } else {
        CONTACT_SEARCH
    };
    let saved = format!(
        "SELECT email_key AS id,email,email_key,display_name,name_key,'saved' AS source,created_at,is_starred
         FROM contacts WHERE {filter}"
    );
    if source == Some(ContactSource::Saved) {
        return format!("WITH scoped_contacts AS MATERIALIZED ({saved})");
    }
    let sender_filter = if single {
        "AND d.sender_key=contact_address_key(?1)"
    } else if source.is_none() {
        SEARCH_MAIL_SENDERS
    } else {
        ""
    };
    let recognized = recognized_ctes(sender_filter);
    let mail = format!(
        "SELECT email_key AS id,email,email_key,display_name,name_key,'mail' AS source,created_at,0 AS is_starred
         FROM recognized WHERE {filter}"
    );
    let visible = if source == Some(ContactSource::Mail) {
        mail
    } else {
        format!("{saved} UNION ALL {mail}")
    };
    format!("WITH {recognized}, scoped_contacts AS MATERIALIZED ({visible})")
}

pub(super) fn matching_address() -> String {
    matching_mail(&scoped_contacts(None, true))
}

fn matching_mail(scoped: &str) -> String {
    matching_mail_for(scoped, "scoped_contacts")
}

fn matching_mail_for(scoped: &str, contacts_cte: &str) -> String {
    let folder = visible_folder();
    format!(
        "{scoped}, address_matches AS (
            SELECT c.id AS contact_id,d.message_id,d.sender_key,d.direction
            FROM {contacts_cte} c JOIN message_correspondence d
              ON d.sender_key=c.email_key AND d.direction='received'
            UNION ALL
            SELECT c.id,d.message_id,d.sender_key,d.direction
            FROM {contacts_cte} c JOIN message_recipients r
              ON r.address_key=c.email_key AND r.visible=1
            JOIN message_correspondence d ON d.message_id=r.message_id AND d.direction='sent'
         ), located AS MATERIALIZED (
            SELECT a.contact_id,a.message_id,a.direction,m.account_id,m.date,m.is_read,
                   ({folder}) AS folder_id,
                   NULLIF(m.provider_message_id,'') AS provider_id,
                   CASE WHEN NULLIF(m.message_id_header,'') IS NOT NULL THEN
                       json_array('envelope',m.message_id_header,a.sender_key,m.date,m.subject,m.to_json,m.cc_json)
                   END AS envelope,
                   m.eml_path IS NOT NULL AS cached
            FROM address_matches a JOIN messages m ON m.id=a.message_id
            WHERE m.is_deleted=0 AND {NOT_MIRRORED_DRAFT} AND {NO_DRAFT_FLAG}
         ), confirmed AS (
            SELECT account_id,envelope,MIN(provider_id) AS provider_id
            FROM located WHERE envelope IS NOT NULL AND provider_id IS NOT NULL
            GROUP BY account_id,envelope HAVING COUNT(DISTINCT provider_id)=1
         ), ranked AS (
            SELECT l.*, ROW_NUMBER() OVER (
                PARTITION BY l.contact_id,l.direction,l.account_id,
                    CASE WHEN COALESCE(l.provider_id,d.provider_id) IS NOT NULL THEN
                         json_array('provider',COALESCE(l.provider_id,d.provider_id))
                         ELSE COALESCE(l.envelope,json_array('local',l.message_id)) END
                ORDER BY COALESCE(f.role,'') IN {AGGREGATE_ROLES},l.cached DESC,l.message_id
            ) AS copy_rank
            FROM located l JOIN folders f ON f.id=l.folder_id
            LEFT JOIN confirmed d ON d.account_id=l.account_id AND d.envelope=l.envelope
         ), correspondence AS (
            SELECT contact_id,message_id,direction,date,folder_id,is_read FROM ranked WHERE copy_rank=1
         )"
    )
}

fn directory_sql(scoped: &str) -> String {
    let matching = matching_mail(scoped);
    format!(
        "{matching}, totals AS (
            SELECT contact_id, SUM(direction='received') AS received_count,
                   SUM(direction='sent') AS sent_count,
                   SUM(direction='received' AND is_read=0) AS unread_count, MAX(date) AS last_date
            FROM correspondence GROUP BY contact_id
         )
         SELECT c.id,c.email,c.display_name,c.source,c.created_at,
                COALESCE(t.received_count,0) AS received_count,
                COALESCE(t.sent_count,0) AS sent_count,
                COALESCE(t.unread_count,0) AS unread_count,t.last_date,c.is_starred,
                (SELECT COUNT(*) FROM scoped_contacts) AS total
         FROM scoped_contacts c LEFT JOIN totals t ON t.contact_id=c.id"
    )
}

fn paged_directory_sql(scoped: &str, ordering: &str) -> String {
    let paged = format!(
        "{scoped}, paged_contacts AS MATERIALIZED (
            SELECT * FROM scoped_contacts c ORDER BY {ordering} LIMIT ?2 OFFSET ?3
        )"
    );
    let matching = matching_mail_for(&paged, "paged_contacts");
    format!(
        "{matching}, totals AS (
            SELECT contact_id, SUM(direction='received') AS received_count,
                   SUM(direction='sent') AS sent_count,
                   SUM(direction='received' AND is_read=0) AS unread_count, MAX(date) AS last_date
            FROM correspondence GROUP BY contact_id
         )
         SELECT c.id,c.email,c.display_name,c.source,c.created_at,
                COALESCE(t.received_count,0) AS received_count,
                COALESCE(t.sent_count,0) AS sent_count,
                COALESCE(t.unread_count,0) AS unread_count,t.last_date,c.is_starred,
                (SELECT COUNT(*) FROM scoped_contacts) AS total
         FROM paged_contacts c LEFT JOIN totals t ON t.contact_id=c.id
         ORDER BY {ordering}"
    )
}

fn directory_contact(row: &Row<'_>) -> rusqlite::Result<DirectoryContact> {
    Ok(DirectoryContact {
        contact: read_contact(row)?,
        created_at: row.get(4)?,
        received_count: row.get(5)?,
        sent_count: row.get(6)?,
        unread_count: row.get(7)?,
        last_correspondence_at: row.get(8)?,
        is_starred: row.get(9)?,
    })
}

fn preparing(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM correspondence_backfill)",
        [],
        |row| row.get(0),
    )?)
}

pub fn directory(database: &Database, request: &DirectoryQuery) -> Result<DirectoryPage> {
    let term = search_term(&request.query)?;
    let scoped = scoped_contacts(term.is_empty().then_some(request.source), false);
    let offset = i64::try_from(request.offset).map_err(|_| {
        CoreError::InvalidInput(
            i18n::pick("联系人分页位置无效", "Invalid contact page offset").into(),
        )
    })?;
    let limit = request.limit.unwrap_or(100).clamp(1, 100);
    let order = match request.order {
        SortOrder::Asc => "ASC",
        SortOrder::Desc => "DESC",
    };
    let ordering = match request.sort {
        SortField::Added => format!("c.created_at {order},c.email_key"),
        SortField::Name => {
            format!("COALESCE(NULLIF(c.name_key,''),c.email_key) {order},c.email_key")
        }
        SortField::Received => format!("received_count {order},c.created_at DESC,c.email_key"),
        SortField::Unread => format!("unread_count {order},c.created_at DESC,c.email_key"),
        SortField::Sent => format!("sent_count {order},c.created_at DESC,c.email_key"),
        SortField::Recent => {
            format!("t.last_date IS NULL,t.last_date {order},c.created_at DESC,c.email_key")
        }
        SortField::Count => {
            format!("(received_count+sent_count) {order},c.created_at DESC,c.email_key")
        }
    };
    let page_first = matches!(request.sort, SortField::Added | SortField::Name);
    database.with_connection(|db| {
        let query_sql = if page_first {
            paged_directory_sql(&scoped, &ordering)
        } else {
            let sql = directory_sql(&scoped);
            format!("{sql} ORDER BY {ordering} LIMIT ?2 OFFSET ?3")
        };
        let mut statement = db.prepare_cached(&query_sql)?;
        let mut rows = statement.query(params![term, limit, offset])?;
        let mut total = 0;
        let mut contacts = Vec::new();
        while let Some(row) = rows.next()? {
            total = row.get(10)?;
            contacts.push(directory_contact(row)?);
        }
        if contacts.is_empty() && offset > 0 {
            total = db
                .prepare_cached(&format!("{scoped} SELECT COUNT(*) FROM scoped_contacts"))?
                .query_row([&term], |row| row.get(0))?;
        }
        Ok(DirectoryPage {
            contacts,
            total,
            preparing: preparing(db)?,
        })
    })
}

pub fn history(database: &Database, contact_id: &str) -> Result<ContactHistory> {
    database.with_connection(|db| {
        let contact = db
            .prepare_cached(&directory_sql(&scoped_contacts(None, true)))?
            .query_row([contact_id], directory_contact)
            .optional()?
            .ok_or_else(|| {
                CoreError::NotFound(i18n::pick("联系人已不存在", "Contact no longer exists").into())
            })?;
        Ok(ContactHistory {
            contact,
            preparing: preparing(db)?,
        })
    })
}

pub fn messages(
    database: &Database,
    scope: &MailScope,
    offset: usize,
    limit: usize,
) -> Result<Vec<MessageSummary>> {
    Ok(messages_page(database, scope, offset, limit)?.rows)
}

pub fn messages_page(
    database: &Database,
    scope: &MailScope,
    offset: usize,
    limit: usize,
) -> Result<MailListPage<MessageSummary>> {
    let offset_i64 = i64::try_from(offset).map_err(|_| {
        CoreError::InvalidInput(
            i18n::pick("邮件分页位置无效", "Invalid message page offset").into(),
        )
    })?;
    let clamped_limit = limit.clamp(1, 250);
    let sql = matching_address();
    let retained_reads = scope.retained_reads();
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT {SUMMARY},c.folder_id FROM correspondence c
             JOIN messages m ON m.id=c.message_id WHERE c.direction=?2 AND {READ_FILTER}
             ORDER BY c.date DESC,c.message_id LIMIT ?4 OFFSET ?5"
        ))?;
        let rows = statement
            .query_map(
                params![
                    scope.contact_id,
                    scope.direction.as_str(),
                    retained_reads,
                    clamped_limit,
                    offset_i64
                ],
                summary_with_folder,
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let total = if offset == 0 && rows.len() < clamped_limit {
            rows.len()
        } else {
            let mut count_statement = db.prepare_cached(&format!(
                "{sql} SELECT count(*) FROM correspondence c
                 WHERE c.direction=?2 AND {READ_FILTER}"
            ))?;
            count_statement.query_row(
                params![scope.contact_id, scope.direction.as_str(), retained_reads],
                |row| row.get::<_, usize>(0),
            )?
        };
        Ok(MailListPage { rows, total })
    })
}

pub(crate) fn search_ids(database: &Database, scope: &MailScope) -> Result<Vec<String>> {
    let sql = matching_address();
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT message_id FROM correspondence c WHERE c.direction=?2 AND {READ_FILTER}"
        ))?;
        let rows = statement.query_map(
            params![
                scope.contact_id,
                scope.direction.as_str(),
                scope.retained_reads()
            ],
            |row| row.get(0),
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

const MAX_SUMMARY_IDS: usize = 250;
const MAX_SELECTABLE_IDS: usize = 10_000;

pub fn search_summaries(
    database: &Database,
    scope: &MailScope,
    ids: &[String],
) -> Result<Vec<MessageSummary>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids = &ids[..ids.len().min(MAX_SUMMARY_IDS)];
    let sql = matching_address();
    let ids = serde_json::json!(ids).to_string();
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT {SUMMARY},c.folder_id FROM json_each(?4) requested
             JOIN correspondence c ON c.message_id=requested.value AND c.direction=?2
             JOIN messages m ON m.id=c.message_id WHERE {READ_FILTER} ORDER BY requested.key"
        ))?;
        let rows = statement.query_map(
            params![
                scope.contact_id,
                scope.direction.as_str(),
                scope.retained_reads(),
                ids
            ],
            summary_with_folder,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub fn selectable(
    database: &Database,
    scope: &MailScope,
    ids: Option<&[String]>,
) -> Result<Vec<SelectableMessage>> {
    if ids.is_some_and(|slice| slice.is_empty()) {
        return Ok(Vec::new());
    }
    let sql = matching_address();
    let ids = ids.map(|ids| {
        let capped = &ids[..ids.len().min(MAX_SELECTABLE_IDS)];
        serde_json::json!(capped).to_string()
    });
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT m.id,m.account_id,m.is_read,m.is_starred
             FROM correspondence c JOIN messages m ON m.id=c.message_id
             WHERE c.direction=?2 AND {READ_FILTER}
               AND (?4 IS NULL OR c.message_id IN (SELECT value FROM json_each(?4)))"
        ))?;
        let rows = statement.query_map(
            params![
                scope.contact_id,
                scope.direction.as_str(),
                scope.retained_reads(),
                ids
            ],
            |row| {
                Ok(SelectableMessage {
                    id: row.get(0)?,
                    account_id: row.get(1)?,
                    is_read: row.get(2)?,
                    is_starred: row.get(3)?,
                    group_key: None,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

fn summary_with_folder(row: &Row<'_>) -> rusqlite::Result<MessageSummary> {
    let mut summary = summary_row(row)?;
    summary.folder_id = Some(row.get(10)?);
    Ok(summary)
}
