use crate::{
    database::Database,
    mailbox::{
        summary_row, MessageSummary, SelectableMessage, EFFECTIVE_FOLDER, NOT_MIRRORED_DRAFT,
        SUMMARY,
    },
    CoreError, Result,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use super::{read_contact, Contact};

mod evidence;
mod flags;
pub(crate) use evidence::{
    backfill, record, record_with_contact_star, remember_delivery, schedule_backfill,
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
}

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    Added,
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

const CONTACT_SEARCH: &str = "(?1='' OR instr(name_key,?1)>0 OR instr(email_key,?1)>0)";
const CONTACT_ID: &str = "id=?1";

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

fn matching_mail(contact_filter: &str) -> String {
    let folder = visible_folder();
    format!(
        "WITH scoped_contacts AS MATERIALIZED (
            SELECT id,email,email_key,display_name,created_at,is_starred FROM contacts WHERE {contact_filter}
         ), address_matches AS (
            SELECT c.id AS contact_id,d.message_id,d.sender_key,d.direction
            FROM scoped_contacts c JOIN message_correspondence d
              ON d.sender_key=c.email_key AND d.direction='received'
            UNION ALL
            SELECT c.id,d.message_id,d.sender_key,d.direction
            FROM scoped_contacts c JOIN message_recipients r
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

fn directory_sql(contact_filter: &str) -> String {
    let matching = matching_mail(contact_filter);
    format!(
        "{matching}, totals AS (
            SELECT contact_id, SUM(direction='received') AS received_count,
                   SUM(direction='sent') AS sent_count,
                   SUM(direction='received' AND is_read=0) AS unread_count, MAX(date) AS last_date
            FROM correspondence GROUP BY contact_id
         )
         SELECT c.id,c.email,c.display_name,c.created_at,
                COALESCE(t.received_count,0) AS received_count,
                COALESCE(t.sent_count,0) AS sent_count,
                COALESCE(t.unread_count,0) AS unread_count,t.last_date,c.is_starred
         FROM scoped_contacts c LEFT JOIN totals t ON t.contact_id=c.id"
    )
}

fn directory_contact(row: &Row<'_>) -> rusqlite::Result<DirectoryContact> {
    Ok(DirectoryContact {
        contact: read_contact(row)?,
        created_at: row.get(3)?,
        received_count: row.get(4)?,
        sent_count: row.get(5)?,
        unread_count: row.get(6)?,
        last_correspondence_at: row.get(7)?,
        is_starred: row.get(8)?,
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
    let term = request.query.trim().to_lowercase();
    if term.len() > 1000 {
        return Err(CoreError::InvalidInput("联系人搜索内容过长".into()));
    }
    let offset = i64::try_from(request.offset)
        .map_err(|_| CoreError::InvalidInput("联系人分页位置无效".into()))?;
    let limit = request.limit.unwrap_or(100).clamp(1, 100);
    let order = match request.order {
        SortOrder::Asc => "ASC",
        SortOrder::Desc => "DESC",
    };
    let ordering = match request.sort {
        SortField::Added => format!("c.created_at {order},c.email_key"),
        SortField::Recent => {
            format!("t.last_date IS NULL,t.last_date {order},c.created_at DESC,c.email_key")
        }
        SortField::Count => {
            format!("(received_count+sent_count) {order},c.created_at DESC,c.email_key")
        }
    };
    database.with_connection(|db| {
        let total = db.query_row(
            &format!("SELECT COUNT(*) FROM contacts WHERE {CONTACT_SEARCH}"),
            [&term],
            |row| row.get(0),
        )?;
        let sql = directory_sql(CONTACT_SEARCH);
        let mut statement =
            db.prepare_cached(&format!("{sql} ORDER BY {ordering} LIMIT ?2 OFFSET ?3"))?;
        let contacts = statement
            .query_map(params![term, limit, offset], directory_contact)?
            .collect::<rusqlite::Result<_>>()?;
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
            .prepare_cached(&directory_sql(CONTACT_ID))?
            .query_row([contact_id], directory_contact)
            .optional()?
            .ok_or_else(|| CoreError::NotFound("联系人已不存在".into()))?;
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
    let offset =
        i64::try_from(offset).map_err(|_| CoreError::InvalidInput("邮件分页位置无效".into()))?;
    let sql = matching_mail(CONTACT_ID);
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT {SUMMARY},c.folder_id FROM correspondence c
             JOIN messages m ON m.id=c.message_id WHERE c.direction=?2
             ORDER BY c.date DESC,c.message_id LIMIT ?3 OFFSET ?4"
        ))?;
        let rows = statement.query_map(
            params![
                scope.contact_id,
                scope.direction.as_str(),
                limit.clamp(1, 250),
                offset
            ],
            summary_with_folder,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub(crate) fn search_ids(database: &Database, scope: &MailScope) -> Result<Vec<String>> {
    let sql = matching_mail(CONTACT_ID);
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT message_id FROM correspondence WHERE direction=?2"
        ))?;
        let rows = statement
            .query_map(params![scope.contact_id, scope.direction.as_str()], |row| {
                row.get(0)
            })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })
}

pub fn search_summaries(
    database: &Database,
    scope: &MailScope,
    ids: &[String],
) -> Result<Vec<MessageSummary>> {
    let sql = matching_mail(CONTACT_ID);
    let ids = serde_json::json!(ids).to_string();
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT {SUMMARY},c.folder_id FROM json_each(?3) requested
             JOIN correspondence c ON c.message_id=requested.value AND c.direction=?2
             JOIN messages m ON m.id=c.message_id ORDER BY requested.key"
        ))?;
        let rows = statement.query_map(
            params![scope.contact_id, scope.direction.as_str(), ids],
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
    let sql = matching_mail(CONTACT_ID);
    let ids = ids.map(|ids| serde_json::json!(ids).to_string());
    database.with_connection(|db| {
        let mut statement = db.prepare_cached(&format!(
            "{sql} SELECT m.id,m.account_id,m.is_read,m.is_starred
             FROM correspondence c JOIN messages m ON m.id=c.message_id
             WHERE c.direction=?2 AND (?3 IS NULL OR c.message_id IN (SELECT value FROM json_each(?3)))"
        ))?;
        let rows = statement.query_map(params![scope.contact_id, scope.direction.as_str(), ids], |row| {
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

fn summary_with_folder(row: &Row<'_>) -> rusqlite::Result<MessageSummary> {
    let mut summary = summary_row(row)?;
    summary.folder_id = Some(row.get(10)?);
    Ok(summary)
}
