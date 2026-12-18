use crate::i18n;
use crate::{
    database::Database,
    email_ai::enqueue_auto_arrival,
    events::{CoreEvent, MailNotice},
    mailbox::{decode_addresses, update_unread, MailAddress, NOT_MIRRORED_DRAFT},
    sync::{enqueue_mutation, MailSync, Mutation},
    CoreError, Result,
};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub priority: u32,
    pub match_mode: MatchMode,
    pub conditions: Vec<Condition>,
    pub actions: Vec<Action>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    All,
    Any,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Condition {
    pub field: Field,
    pub operator: Operator,
    pub value: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Account,
    Sender,
    Recipient,
    Subject,
    Body,
    HasAttachment,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Contains,
    Equals,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Move { folder_id: String },
    MarkRead,
    Star,
    MuteNotification,
    Delete,
}

#[derive(Default, Serialize)]
pub struct RunResult {
    pub matched: usize,
    pub skipped: usize,
}

pub fn list(database: &Database) -> Result<Vec<Rule>> {
    database.with_connection(|db| read_rules(db, false))
}

fn read_rules(db: &Connection, enabled_only: bool) -> Result<Vec<Rule>> {
    let mut statement = db.prepare_cached(
        "SELECT id,name,enabled,priority,match_mode,conditions_json,actions_json
        FROM rules WHERE NOT ?1 OR enabled=1 ORDER BY priority,id",
    )?;
    let rows = statement.query_map([enabled_only], |row| {
        let json = |index| row.get::<_, String>(index);
        let conditions = serde_json::from_str(&json(5)?).map_err(|error| bad_json(5, error))?;
        let actions = serde_json::from_str(&json(6)?).map_err(|error| bad_json(6, error))?;
        Ok(Rule {
            id: row.get(0)?,
            name: row.get(1)?,
            enabled: row.get(2)?,
            priority: row.get(3)?,
            match_mode: if row.get::<_, String>(4)? == "all" {
                MatchMode::All
            } else {
                MatchMode::Any
            },
            conditions,
            actions,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn save(database: &Database, mut rule: Rule) -> Result<Rule> {
    rule.name = rule.name.trim().into();
    if rule.name.is_empty()
        || rule.name.chars().count() > 100
        || rule.conditions.is_empty()
        || rule.conditions.len() > 32
        || rule.actions.is_empty()
        || rule.actions.len() > 16
    {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "请填写规则名称、条件和操作",
                "Enter a rule name, conditions and actions",
            )
            .into(),
        ));
    }
    for condition in &mut rule.conditions {
        condition.value = condition.value.trim().into();
        if condition.value.is_empty()
            || condition.value.len() > 2000
            || (condition.field == Field::HasAttachment
                && !matches!(condition.value.as_str(), "true" | "false"))
        {
            return Err(CoreError::InvalidInput(
                i18n::pick("请填写有效的匹配条件", "Enter a valid matching condition").into(),
            ));
        }
    }
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        for action in &rule.actions {
            if let Action::Move { folder_id } = action {
                let exists = transaction.query_row(
                    "SELECT EXISTS(SELECT 1 FROM folders WHERE id=?1 AND selectable=1)",
                    [folder_id],
                    |row| row.get::<_, bool>(0),
                )?;
                if !exists {
                    return Err(CoreError::InvalidInput(
                        i18n::pick(
                            "请选择有效的目标邮件文件夹",
                            "Choose a valid destination folder",
                        )
                        .into(),
                    ));
                }
            }
        }
        if rule.id.is_empty() {
            rule.id = Uuid::new_v4().to_string();
            rule.priority = transaction.query_row(
                "SELECT COALESCE(max(priority)+1,0) FROM rules",
                [],
                |row| row.get(0),
            )?;
        } else {
            rule.priority = transaction
                .query_row(
                    "SELECT priority FROM rules WHERE id=?1",
                    [&rule.id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| {
                    CoreError::NotFound(i18n::pick("规则已不存在", "Rule no longer exists").into())
                })?;
        }
        let mode = match rule.match_mode {
            MatchMode::All => "all",
            MatchMode::Any => "any",
        };
        let conditions = serde_json::to_string(&rule.conditions).map_err(|_| json_error())?;
        let actions = serde_json::to_string(&rule.actions).map_err(|_| json_error())?;
        transaction.execute(
            "INSERT INTO rules(id,name,enabled,priority,match_mode,conditions_json,actions_json)
            VALUES (?1,?2,?3,?4,?5,?6,?7) ON CONFLICT(id) DO UPDATE SET
            name=excluded.name,enabled=excluded.enabled,match_mode=excluded.match_mode,
            conditions_json=excluded.conditions_json,actions_json=excluded.actions_json",
            params![
                rule.id,
                rule.name,
                rule.enabled,
                rule.priority,
                mode,
                conditions,
                actions
            ],
        )?;
        transaction.commit()?;
        Ok(())
    })?;
    Ok(rule)
}

pub fn delete(database: &Database, id: &str) -> Result<()> {
    database.with_connection(|db| {
        db.execute("DELETE FROM rules WHERE id=?1", [id])?;
        Ok(())
    })
}

pub fn reorder(database: &Database, ids: &[String]) -> Result<()> {
    database.with_connection(|db| {
        let transaction = db.transaction()?;
        let count: usize =
            transaction.query_row("SELECT count(*) FROM rules", [], |row| row.get(0))?;
        if count != ids.len() || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
            return Err(CoreError::InvalidInput(
                i18n::pick(
                    "规则列表已变更，请刷新后重试",
                    "The rule list changed. Refresh and try again.",
                )
                .into(),
            ));
        }
        for (priority, id) in ids.iter().enumerate() {
            if transaction.execute(
                "UPDATE rules SET priority=?2 WHERE id=?1",
                params![id, priority],
            )? != 1
            {
                return Err(CoreError::NotFound(
                    i18n::pick("规则已不存在", "Rule no longer exists").into(),
                ));
            }
        }
        transaction.commit()?;
        Ok(())
    })
}

struct Candidate {
    id: String,
    account: String,
    folder: String,
    sender: String,
    sender_address: String,
    recipients: Vec<MailAddress>,
    subject: String,
    body: Option<String>,
    has_attachment: Option<bool>,
}

const CANDIDATES: &str = "SELECT m.id,m.account_id,f.id,m.sender_name,m.sender_address,m.to_json,m.cc_json,m.bcc_json,
    m.subject,CASE WHEN m.eml_path IS NOT NULL THEN m.body_text END,
    CASE WHEN m.has_attachments=1 OR m.eml_path IS NOT NULL THEN m.has_attachments END
    FROM messages m JOIN folders f ON f.account_id=m.account_id WHERE m.is_deleted=0
    AND (m.move_to=f.id OR EXISTS(SELECT 1 FROM message_folders mf WHERE mf.message_id=m.id AND mf.folder_id=f.id AND f.id IS NOT m.move_from))";

fn read_candidate(row: &Row<'_>) -> rusqlite::Result<Candidate> {
    let recipients =
        |index| -> rusqlite::Result<_> { Ok(decode_addresses(&row.get::<_, String>(index)?)) };
    let to = recipients(5)?;
    let cc = recipients(6)?;
    let bcc = recipients(7)?;
    Ok(Candidate {
        id: row.get(0)?,
        account: row.get(1)?,
        folder: row.get(2)?,
        sender: row.get(3)?,
        sender_address: row.get(4)?,
        recipients: to.into_iter().chain(cc).chain(bcc).collect(),
        subject: row.get(8)?,
        body: row.get(9)?,
        has_attachment: row.get(10)?,
    })
}

const RUN_RULES_BATCH_SIZE: usize = 100;

struct CompiledCondition<'a> {
    field: Field,
    operator: Operator,
    raw_value: &'a str,
    value_lower: String,
    expected_attachment: bool,
}

struct CompiledRule<'a> {
    match_mode: MatchMode,
    conditions: Vec<CompiledCondition<'a>>,
    actions: &'a [Action],
}

fn compile_rules(rules: &[Rule]) -> Vec<CompiledRule<'_>> {
    rules
        .iter()
        .map(|rule| CompiledRule {
            match_mode: rule.match_mode,
            conditions: rule
                .conditions
                .iter()
                .map(|condition| CompiledCondition {
                    field: condition.field,
                    operator: condition.operator,
                    raw_value: condition.value.as_str(),
                    value_lower: condition.value.to_lowercase(),
                    expected_attachment: condition.value == "true",
                })
                .collect(),
            actions: &rule.actions,
        })
        .collect()
}

struct CandidateMatchCache<'a> {
    candidate: &'a Candidate,
    sender_lower: Option<String>,
    sender_address_lower: Option<String>,
    recipients_lower: Option<Vec<(String, String)>>,
    subject_lower: Option<String>,
    body_lower: Option<Option<String>>,
}

impl<'a> CandidateMatchCache<'a> {
    fn new(candidate: &'a Candidate) -> Self {
        Self {
            candidate,
            sender_lower: None,
            sender_address_lower: None,
            recipients_lower: None,
            subject_lower: None,
            body_lower: None,
        }
    }
}

#[inline]
fn compare_lower(text_lower: &str, condition: &CompiledCondition<'_>) -> bool {
    match condition.operator {
        Operator::Contains => text_lower.contains(&condition.value_lower),
        Operator::Equals => text_lower == condition.value_lower,
    }
}

fn condition_applies(
    condition: &CompiledCondition<'_>,
    cache: &mut CandidateMatchCache<'_>,
) -> Option<bool> {
    Some(match condition.field {
        Field::Account => cache.candidate.account == condition.raw_value,
        Field::Sender => {
            let addr = cache
                .sender_address_lower
                .get_or_insert_with(|| cache.candidate.sender_address.to_lowercase());
            if compare_lower(addr, condition) {
                return Some(true);
            }
            let name = cache
                .sender_lower
                .get_or_insert_with(|| cache.candidate.sender.to_lowercase());
            compare_lower(name, condition)
        }
        Field::Recipient => {
            let recipients = cache.recipients_lower.get_or_insert_with(|| {
                cache
                    .candidate
                    .recipients
                    .iter()
                    .map(|entry| (entry.address.to_lowercase(), entry.name.to_lowercase()))
                    .collect()
            });
            recipients.iter().any(|(addr, name)| {
                compare_lower(addr, condition) || compare_lower(name, condition)
            })
        }
        Field::Subject => {
            let subject = cache
                .subject_lower
                .get_or_insert_with(|| cache.candidate.subject.to_lowercase());
            compare_lower(subject, condition)
        }
        Field::Body => {
            let body = cache
                .body_lower
                .get_or_insert_with(|| cache.candidate.body.as_deref().map(str::to_lowercase));
            compare_lower(body.as_deref()?, condition)
        }
        Field::HasAttachment => cache.candidate.has_attachment? == condition.expected_attachment,
    })
}

fn matches(rule: &CompiledRule<'_>, cache: &mut CandidateMatchCache<'_>) -> Option<bool> {
    let all = matches!(rule.match_mode, MatchMode::All);
    let mut pending = false;
    for condition in &rule.conditions {
        match condition_applies(condition, cache) {
            Some(result) if result != all => return Some(result),
            Some(_) => {}
            None => pending = true,
        }
    }
    (!pending).then_some(all)
}

#[derive(Default)]
struct Outcome {
    matched: bool,
    muted: bool,
    updated: bool,
}

fn evaluate(
    db: &Connection,
    rules: &[CompiledRule<'_>],
    candidate: &Candidate,
    move_folder_cache: &mut HashMap<(String, String), bool>,
) -> Result<Option<Outcome>> {
    let mut cache = CandidateMatchCache::new(candidate);
    let mut matching = Vec::new();
    for rule in rules {
        match matches(rule, &mut cache) {
            Some(true) => matching.push(rule),
            Some(false) => {}
            None => return Ok(None),
        }
    }
    let mut outcome = Outcome {
        matched: !matching.is_empty(),
        ..Default::default()
    };
    // Notification mute applies even when a preceding matched action deleted the message.
    outcome.muted = matching.iter().any(|rule| {
        rule.actions
            .iter()
            .any(|action| matches!(action, Action::MuteNotification))
    });
    for rule in matching {
        for action in rule.actions {
            let mutation = match action {
                Action::MuteNotification => continue,
                Action::MarkRead => Mutation::Read { value: true },
                Action::Star => Mutation::Star { value: true },
                Action::Delete => Mutation::Delete,
                Action::Move { folder_id } => {
                    let key = (folder_id.clone(), candidate.account.clone());
                    let same_account = if let Some(&cached) = move_folder_cache.get(&key) {
                        cached
                    } else {
                        let mut check = db.prepare_cached(
                            "SELECT EXISTS(SELECT 1 FROM folders WHERE id=?1 AND account_id=?2 AND selectable=1)",
                        )?;
                        let exists = check
                            .query_row(params![folder_id, candidate.account], |row| {
                                row.get::<_, bool>(0)
                            })?;
                        move_folder_cache.insert(key, exists);
                        exists
                    };
                    if !same_account {
                        continue;
                    }
                    Mutation::Move {
                        folder_id: folder_id.clone(),
                    }
                }
            };
            match enqueue_mutation(db, &candidate.id, &mutation, Some(&candidate.folder)) {
                Ok(changed) => outcome.updated |= changed.is_some(),
                Err(CoreError::InvalidInput(_)) if matches!(action, Action::Move { .. }) => {
                    continue;
                }
                Err(error) => return Err(error),
            }
            if matches!(action, Action::Delete) {
                outcome.muted = true;
                return Ok(Some(outcome));
            }
        }
    }
    Ok(Some(outcome))
}

impl MailSync {
    pub(crate) fn process_arrivals(&self, account_id: &str) -> Result<()> {
        let intake = self
            .auto_digest_intake
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let process = |auto_since| {
            self.database.with_connection(|db| {
                let transaction = db.transaction()?;
                let rules = read_rules(&transaction, true)?;
                let compiled = compile_rules(&rules);
                let candidates = {
                    let mut statement = transaction.prepare(&format!(
                        "{CANDIDATES}
                    AND {NOT_MIRRORED_DRAFT} AND f.role='inbox' AND m.account_id=?1 AND m.is_arrival=1 AND m.rule_evaluated=0
                    ORDER BY m.eml_path IS NULL,m.date DESC LIMIT 200"
                    ))?;
                    let rows = statement.query_map([account_id], read_candidate)?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()?
                };
                let account_muted = transaction.query_row(
                    "SELECT muted FROM accounts WHERE id=?1",
                    [account_id],
                    |row| row.get::<_, bool>(0),
                )?;
                let mut messages = Vec::new();
                let mut updated = false;
                let mut seen_ids = HashSet::new();
                let mut move_folder_cache = HashMap::new();
                for candidate in candidates {
                    if !seen_ids.insert(candidate.id.clone()) {
                        continue;
                    }
                    let Some(outcome) =
                        evaluate(&transaction, &compiled, &candidate, &mut move_folder_cache)?
                    else {
                        continue;
                    };
                    updated |= outcome.updated;
                    transaction
                        .prepare_cached(
                            "UPDATE messages SET rule_evaluated=1,is_arrival=0 WHERE id=?1",
                        )?
                        .execute([&candidate.id])?;
                    if let Some(since) = auto_since {
                        enqueue_auto_arrival(&transaction, &candidate.id, since)?;
                    }
                    if !account_muted && !outcome.muted {
                        messages.push(MailNotice {
                            account_id: candidate.account,
                            message_id: candidate.id,
                            subject: candidate.subject,
                            sender: if candidate.sender.is_empty() {
                                candidate.sender_address
                            } else {
                                candidate.sender
                            },
                        });
                    }
                }
                if updated {
                    update_unread(&transaction, account_id)?;
                }
                transaction.commit()?;
                Ok((messages, updated))
            })
        };
        let (messages, updated) = match intake {
            Some(intake) => {
                let result = intake.with_since(process)?;
                intake.wake();
                result
            }
            None => process(None)?,
        };
        if updated {
            self.changed(account_id);
        }
        if !messages.is_empty() {
            self.emit(CoreEvent::NewMail { messages });
        }
        Ok(())
    }

    pub async fn run_rules(&self, folder_id: &str) -> Result<RunResult> {
        let (account, ids, rules) = self.database.with_connection(|db| {
            let account: String = db.query_row("SELECT account_id FROM folders WHERE id=?1 AND selectable=1", [folder_id], |row| row.get(0))
                .optional()?.ok_or_else(|| CoreError::NotFound(i18n::pick("邮件文件夹已不存在", "Mail folder no longer exists").into()))?;
            let mut statement = db.prepare(&format!(
                "SELECT id FROM messages m WHERE m.is_deleted=0 AND {NOT_MIRRORED_DRAFT} AND m.account_id=?2
                AND (m.move_to=?1 OR EXISTS(SELECT 1 FROM message_folders mf WHERE mf.message_id=m.id AND mf.folder_id=?1 AND mf.folder_id IS NOT m.move_from)) ORDER BY m.date DESC"
            ))?;
            let rows = statement.query_map(params![folder_id,account], |row| row.get::<_,String>(0))?;
            Ok((account, rows.collect::<rusqlite::Result<Vec<_>>>()?, read_rules(db, true)?))
        })?;
        let mut result = RunResult::default();
        if rules.is_empty() {
            return Ok(result);
        }
        let compiled = compile_rules(&rules);
        let mut body_connection_failed = false;
        for chunk in ids.chunks(RUN_RULES_BATCH_SIZE) {
            let outcomes = self.apply_folder_rules_batch(&compiled, folder_id, chunk)?;
            for (id, mut outcome) in outcomes {
                if outcome.is_none() && !body_connection_failed {
                    match self.raw_message(&id).await {
                        Ok(_) => outcome = self.apply_folder_rules(&compiled, folder_id, &id)?,
                        Err(
                            CoreError::Network(_)
                            | CoreError::Authentication(_)
                            | CoreError::ReauthorizationRequired(_),
                        ) => body_connection_failed = true,
                        Err(_) => {}
                    }
                }
                match outcome {
                    Some(outcome) => result.matched += usize::from(outcome.matched),
                    None => result.skipped += 1,
                }
            }
        }
        self.database
            .with_connection(|db| update_unread(db, &account))?;
        self.changed(&account);
        self.wake(Some(&account)).await;
        Ok(result)
    }

    fn apply_folder_rules_batch(
        &self,
        rules: &[CompiledRule<'_>],
        folder: &str,
        ids: &[String],
    ) -> Result<Vec<(String, Option<Outcome>)>> {
        self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let candidate_sql = format!("{CANDIDATES} AND f.id=?1 AND m.id=?2");
            let mut move_folder_cache = HashMap::new();
            let mut outcomes = Vec::with_capacity(ids.len());
            for id in ids {
                let candidate = transaction
                    .prepare_cached(&candidate_sql)?
                    .query_row(params![folder, id], read_candidate)
                    .optional()?;
                let outcome = match candidate {
                    Some(candidate) => {
                        evaluate(&transaction, rules, &candidate, &mut move_folder_cache)?
                    }
                    None => Some(Outcome::default()),
                };
                outcomes.push((id.clone(), outcome));
            }
            transaction.commit()?;
            Ok(outcomes)
        })
    }

    fn apply_folder_rules(
        &self,
        rules: &[CompiledRule<'_>],
        folder: &str,
        id: &str,
    ) -> Result<Option<Outcome>> {
        self.database.with_connection(|db| {
            let transaction = db.transaction()?;
            let candidate_sql = format!("{CANDIDATES} AND f.id=?1 AND m.id=?2");
            let candidate = transaction
                .prepare_cached(&candidate_sql)?
                .query_row(params![folder, id], read_candidate)
                .optional()?;
            let Some(candidate) = candidate else {
                return Ok(Some(Outcome::default()));
            };
            let mut move_folder_cache = HashMap::new();
            let outcome = evaluate(&transaction, rules, &candidate, &mut move_folder_cache)?;
            transaction.commit()?;
            Ok(outcome)
        })
    }
}

fn bad_json(index: usize, error: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(error))
}

fn json_error() -> CoreError {
    CoreError::Internal(i18n::pick("无法保存客户端规则", "Could not save the rule").into())
}
