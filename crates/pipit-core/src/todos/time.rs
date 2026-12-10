use crate::i18n;
use crate::{CoreError, Result};
use chrono::{DateTime, NaiveDate};
use serde::{Deserialize, Serialize};

pub const SIX_HOURS: i64 = 6 * 60 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReminderMode {
    Off,
    Relative,
    Custom,
}

impl ReminderMode {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Relative => "relative",
            Self::Custom => "custom",
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct TodoFields {
    pub title: String,
    pub details: Option<String>,
    pub deadline_date: Option<String>,
    pub deadline_at: Option<i64>,
    pub reminder_mode: ReminderMode,
    pub custom_reminder_at: Option<i64>,
    #[serde(default)]
    pub rearm_reminder: bool,
}

impl TodoFields {
    pub(super) fn normalized_details(&self) -> Option<&str> {
        self.details
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
}

pub(super) struct Schedule {
    pub mode: ReminderMode,
    pub at: Option<i64>,
    pub replaced: bool,
}

const MAX_DETAILS_CHARS: usize = 10_000;

pub(super) fn validate(fields: &TodoFields) -> Result<()> {
    if fields.title.trim().is_empty()
        || fields.title.chars().count() > 500
        || fields.title.chars().any(char::is_control)
    {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "标题须为 1–500 个字符且不能包含控制字符",
                "Title must be 1–500 characters with no control characters",
            )
            .into(),
        ));
    }
    if fields
        .details
        .as_deref()
        .is_some_and(|details| details.chars().count() > MAX_DETAILS_CHARS)
    {
        return Err(CoreError::InvalidInput(
            i18n::pick(
                "待办详情最多 10,000 个字符",
                "Details must be at most 10,000 characters",
            )
            .into(),
        ));
    }
    if fields.deadline_date.as_deref().is_some_and(|date| {
        date.len() != 10
            || NaiveDate::parse_from_str(date, "%Y-%m-%d").map_or(true, |parsed| {
                parsed.to_string() != date || date.starts_with("0000")
            })
    }) || (fields.deadline_date.is_some() && fields.deadline_at.is_some())
    {
        return Err(CoreError::InvalidInput(
            i18n::pick("请选择有效的截止日期", "Choose a valid due date").into(),
        ));
    }
    for value in [fields.deadline_at, fields.custom_reminder_at]
        .into_iter()
        .flatten()
    {
        if !(-62_135_596_800..=253_402_300_799).contains(&value)
            || DateTime::from_timestamp(value, 0).is_none()
        {
            return Err(CoreError::InvalidInput(
                i18n::pick("请选择有效的日期和时刻", "Choose a valid date and time").into(),
            ));
        }
    }
    Ok(())
}

pub(super) fn schedule(
    fields: &TodoFields,
    previous: Option<&super::Todo>,
    now: i64,
) -> Result<Schedule> {
    let mode = fields.reminder_mode;
    if let Some(old) = previous.filter(|_| !fields.rearm_reminder) {
        let same = mode.as_str() == old.reminder_mode
            && match mode {
                ReminderMode::Relative => fields.deadline_at == old.deadline_at,
                ReminderMode::Custom => fields.custom_reminder_at == old.reminder_at,
                ReminderMode::Off => true,
            };
        if same {
            return Ok(Schedule {
                mode,
                at: old.reminder_at,
                replaced: false,
            });
        }
    }
    let (mode, at) = match mode {
        ReminderMode::Off => (mode, None),
        ReminderMode::Relative => {
            let due = fields.deadline_at.ok_or_else(|| {
                CoreError::InvalidInput(
                    i18n::pick(
                        "提前 6 小时提醒需要具体截止时间",
                        "A reminder 6 hours before requires a specific due time",
                    )
                    .into(),
                )
            })?;
            if due <= now {
                (ReminderMode::Off, None)
            } else {
                (mode, Some((due - SIX_HOURS).max(now)))
            }
        }
        ReminderMode::Custom => (
            mode,
            Some(
                fields
                    .custom_reminder_at
                    .filter(|&at| at > now)
                    .ok_or_else(|| {
                        CoreError::InvalidInput(
                            i18n::pick(
                                "自定义提醒须选择未来的日期和时刻",
                                "Choose a future date and time for a custom reminder",
                            )
                            .into(),
                        )
                    })?,
            ),
        ),
    };
    Ok(Schedule {
        mode,
        at,
        replaced: true,
    })
}
